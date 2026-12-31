use std::io;
use std::process::{ExitStatus, Output, Stdio};

use crewdeck_types::clean_program_env;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
#[cfg(windows)]
use process_wrap::tokio::{CreationFlags, JobObject};
#[cfg(unix)]
use process_wrap::tokio::{ProcessGroup, ProcessSession};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug)]
pub struct ProcessTree(Box<dyn ChildWrapper>);

impl ProcessTree {
    pub fn spawn(mut command: Command) -> io::Result<Self> {
        clean_program_env(command.as_std_mut());
        let mut command = CommandWrap::from(command);
        command.wrap(KillOnDrop);
        #[cfg(unix)]
        command.wrap(ProcessGroup::leader());
        #[cfg(windows)]
        command
            .wrap(CreationFlags(CREATE_NO_WINDOW))
            .wrap(JobObject);
        command.spawn().map(Self)
    }

    #[cfg(unix)]
    pub fn spawn_without_terminal(mut command: Command) -> io::Result<Self> {
        clean_program_env(command.as_std_mut());
        CommandWrap::from(command)
            .wrap(KillOnDrop)
            .wrap(ProcessSession)
            .spawn()
            .map(Self)
    }

    #[cfg(windows)]
    pub fn spawn_without_terminal(command: Command) -> io::Result<Self> {
        Self::spawn(command)
    }

    pub fn stdin(&mut self) -> Option<ChildStdin> {
        self.0.stdin().take()
    }

    pub fn stdout(&mut self) -> Option<ChildStdout> {
        self.0.stdout().take()
    }

    pub fn stderr(&mut self) -> Option<ChildStderr> {
        self.0.stderr().take()
    }

    pub async fn exited(&mut self) -> io::Result<ExitStatus> {
        self.0.inner_mut().wait().await
    }

    pub fn end(&mut self) {
        let _ = self.0.start_kill();
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        if self.0.id().is_some() {
            self.end();
        }
    }
}

pub async fn group_output(mut command: Command) -> io::Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    whole_output(ProcessTree::spawn(command)?).await
}

#[cfg(unix)]
pub async fn session_output(mut command: Command) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    whole_output(ProcessTree::spawn_without_terminal(command)?).await
}

async fn whole_output(mut tree: ProcessTree) -> io::Result<Output> {
    let (stdout, stderr) = tokio::try_join!(read_all(tree.stdout()), read_all(tree.stderr()))?;
    Ok(Output {
        status: tree.exited().await?,
        stdout,
        stderr,
    })
}

async fn read_all(pipe: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        pipe.read_to_end(&mut bytes).await?;
    }
    Ok(bytes)
}

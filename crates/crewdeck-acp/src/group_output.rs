#[cfg(unix)]
use std::any::Any;
use std::io;
use std::process::{Output, Stdio};

use crewdeck_types::clean_program_env;
#[cfg(unix)]
use process_wrap::tokio::{CommandWrap, ProcessSession};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};

pub(crate) async fn group_output(command: &mut Command) -> io::Result<Output> {
    #[cfg(unix)]
    command.process_group(0);
    owned_output(prepared(command).spawn()?).await
}

#[cfg(unix)]
pub(crate) async fn session_output(mut command: Command) -> io::Result<Output> {
    prepared(&mut command).stdin(Stdio::null());
    let child: Box<dyn Any> = CommandWrap::from(command)
        .wrap(ProcessSession)
        .spawn()?
        .into_inner();
    let child = child
        .downcast::<Child>()
        .ok()
        .ok_or_else(|| io::Error::other("the session has no child process"))?;
    owned_output(*child).await
}

fn prepared(command: &mut Command) -> &mut Command {
    clean_program_env(command.as_std_mut());
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
}

async fn owned_output(child: Child) -> io::Result<Output> {
    let mut leader = GroupLeader(child);
    let (stdout, stderr) = tokio::try_join!(
        read_all(leader.0.stdout.take()),
        read_all(leader.0.stderr.take())
    )?;
    let status = leader.0.wait().await?;
    Ok(Output {
        status,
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

struct GroupLeader(Child);

#[cfg(unix)]
impl Drop for GroupLeader {
    fn drop(&mut self) {
        let unreaped = self
            .0
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw);
        if let Some(leader) = unreaped
            && leader != rustix::process::getpgrp()
        {
            let _ = self.0.start_kill();
            let _ = rustix::process::kill_process_group(leader, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;
    use std::time::Duration;

    use super::group_output;

    fn running(pid: &str) -> bool {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .expect("run ps");
        let stat = String::from_utf8_lossy(&output.stdout);
        !stat.trim().is_empty() && !stat.trim().starts_with('Z')
    }

    pub(crate) async fn child_pid(file: &Path) -> String {
        loop {
            if let Ok(pid) = std::fs::read_to_string(file)
                && pid.ends_with('\n')
            {
                return pid.trim().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    pub(crate) async fn assert_ends(pid: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while running(pid) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the child process is still running");
    }

    #[tokio::test]
    async fn a_dropped_program_takes_its_child_processes_with_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("child");
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("sleep 600 & echo $! > \"$1\"; wait")
            .arg("program")
            .arg(&file);

        let pid = tokio::select! {
            output = group_output(&mut command) => panic!("the program must hang: {output:?}"),
            pid = tokio::time::timeout(Duration::from_secs(60), child_pid(&file)) => {
                pid.expect("the program starts its child")
            }
        };

        assert_ends(&pid).await;
    }
}

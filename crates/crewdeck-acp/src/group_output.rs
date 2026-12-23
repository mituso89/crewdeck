use std::io;
use std::process::Output;

use tokio::process::Command;

pub(crate) async fn group_output(command: &mut Command) -> io::Result<Output> {
    #[cfg(unix)]
    command.process_group(0);
    let child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    #[cfg(unix)]
    let mut group = ProcessGroup(child.id());
    let output = child.wait_with_output().await;
    #[cfg(unix)]
    if output.is_ok() {
        group.0 = None;
    }
    output
}

#[cfg(unix)]
struct ProcessGroup(Option<u32>);

#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(leader) = self
            .0
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(leader, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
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

    async fn child_pid(file: &Path) -> String {
        loop {
            if let Ok(pid) = std::fs::read_to_string(file)
                && pid.ends_with('\n')
            {
                return pid.trim().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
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

        tokio::time::timeout(Duration::from_secs(10), async {
            while running(&pid) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the child process is still running");
    }
}

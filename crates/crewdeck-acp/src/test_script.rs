use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub(crate) fn write_script(path: &Path, body: &str) {
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg("printf '#!/bin/sh\\n%s\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"")
        .arg("write_script")
        .arg(path)
        .arg(body)
        .status()
        .expect("run the script writer");
    assert!(status.success(), "write {}: {status}", path.display());
}

fn running(pid: &str) -> bool {
    let output = Command::new("ps")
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

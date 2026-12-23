use std::path::Path;
use std::process::Command;

use crate::support::read_log_lines;

pub fn agent_pids(log: &Path) -> Vec<u64> {
    let mut pids = Vec::new();
    for line in read_log_lines(log) {
        if line["type"] == "start"
            && let Some(pid) = line["pid"].as_u64()
            && !pids.contains(&pid)
        {
            pids.push(pid);
        }
    }
    pids
}

pub fn process_running(pid: u64) -> bool {
    let pid_text = pid.to_string();
    if cfg!(windows) {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid_text}"), "/NH"])
            .output()
            .expect("run tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&pid_text)
    } else {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid_text])
            .output()
            .expect("run ps");
        let stat = String::from_utf8_lossy(&output.stdout);
        output.status.success() && !stat.trim().is_empty() && !stat.trim().starts_with('Z')
    }
}

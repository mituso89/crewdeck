use std::net::SocketAddr;

use crewdeck_types::AGENT_SESSION_VAR;
use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const PARENTS_CHECKED: usize = 64;

pub(super) fn is_from_an_agent(caller: SocketAddr) -> bool {
    program_at(caller).is_some_and(was_started_by_an_agent)
}

fn program_at(caller: SocketAddr) -> Option<Pid> {
    listeners::get_all()
        .ok()?
        .into_iter()
        .find(|connection| connection.socket == caller)
        .map(|connection| Pid::from_u32(connection.process.pid))
}

fn was_started_by_an_agent(program: Pid) -> bool {
    let Ok(mut system) = System::new() else {
        return false;
    };
    let mut child_started = u64::MAX;
    let mut next = Some(program);
    for _ in 0..PARENTS_CHECKED {
        let Some(pid) = next else {
            return false;
        };
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            false,
            ProcessRefreshKind::nothing().with_environ(UpdateKind::Always),
        );
        let Some(process) = system
            .process(pid)
            .filter(|process| process.start_time() <= child_started)
        else {
            return false;
        };
        if has_agent_marker(process) {
            return true;
        }
        child_started = process.start_time();
        next = process.parent();
    }
    false
}

fn has_agent_marker(process: &Process) -> bool {
    process.environ().iter().any(|entry| {
        entry
            .to_string_lossy()
            .strip_prefix(AGENT_SESSION_VAR)
            .is_some_and(|value| value.starts_with('='))
    })
}

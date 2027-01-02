use std::collections::HashSet;
use std::net::SocketAddr;

#[cfg(target_os = "linux")]
use super::connection::programs_on;
use crewdeck_types::AGENT_SESSION_VAR;
use listeners::Protocol;
use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const PARENTS_CHECKED: usize = 64;

pub(super) fn is_from_an_agent(caller: SocketAddr, door: Option<SocketAddr>) -> bool {
    let caller = canonical(caller);
    let mut programs = door.map_or_else(HashSet::new, |door| programs_on(caller, canonical(door)));
    if programs.is_empty() {
        programs = programs_at(caller);
    }
    programs.into_iter().any(was_started_by_an_agent)
}

fn canonical(address: SocketAddr) -> SocketAddr {
    SocketAddr::new(address.ip().to_canonical(), address.port())
}

#[cfg(not(target_os = "linux"))]
fn programs_on(_caller: SocketAddr, _door: SocketAddr) -> HashSet<Pid> {
    HashSet::new()
}

fn programs_at(caller: SocketAddr) -> HashSet<Pid> {
    listeners::get_all()
        .unwrap_or_default()
        .into_iter()
        .filter(|connection| {
            connection.protocol == Protocol::TCP
                && connection.socket.port() == caller.port()
                && connection.socket.ip().to_canonical() == caller.ip()
        })
        .map(|connection| Pid::from_u32(connection.process.pid))
        .collect()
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

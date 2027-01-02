use std::collections::HashSet;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;

use sysinfo::Pid;

const TABLES: [&str; 2] = ["/proc/self/net/tcp", "/proc/self/net/tcp6"];
const LOCAL_ADDRESS: usize = 1;
const REMOTE_ADDRESS: usize = 2;
const SOCKET_NUMBER: usize = 9;
const NO_SOCKET: &str = "0";

pub(super) fn programs_on(caller: SocketAddr, door: SocketAddr) -> HashSet<Pid> {
    let sockets: HashSet<String> = TABLES
        .iter()
        .filter_map(|table| fs::read_to_string(table).ok())
        .flat_map(|table| sockets_between(&table, caller, door))
        .collect();
    if sockets.is_empty() {
        return HashSet::new();
    }
    let Ok(programs) = fs::read_dir("/proc") else {
        return HashSet::new();
    };
    programs
        .flatten()
        .filter_map(|program| {
            let pid = program.file_name().to_str()?.parse().ok()?;
            holds_one_of(&program.path(), &sockets).then_some(pid)
        })
        .collect()
}

fn holds_one_of(program: &Path, sockets: &HashSet<String>) -> bool {
    let Ok(files) = fs::read_dir(program.join("fd")) else {
        return false;
    };
    files
        .flatten()
        .filter_map(|file| fs::read_link(file.path()).ok())
        .any(|file| file.to_str().is_some_and(|file| sockets.contains(file)))
}

fn sockets_between(table: &str, caller: SocketAddr, door: SocketAddr) -> Vec<String> {
    table
        .lines()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            let local = address_in(columns.get(LOCAL_ADDRESS)?)?;
            let remote = address_in(columns.get(REMOTE_ADDRESS)?)?;
            let socket = *columns.get(SOCKET_NUMBER)?;
            (local == caller && remote == door && socket != NO_SOCKET)
                .then(|| format!("socket:[{socket}]"))
        })
        .collect()
}

fn address_in(column: &str) -> Option<SocketAddr> {
    let (address, port) = column.split_once(':')?;
    let words: Vec<[u8; 4]> = address
        .as_bytes()
        .chunks(8)
        .map(|word| u32::from_str_radix(std::str::from_utf8(word).ok()?, 16).ok())
        .map(|word| word.map(u32::to_ne_bytes))
        .collect::<Option<_>>()?;
    let address = match words.as_slice() {
        [v4] => IpAddr::from(Ipv4Addr::from(*v4)),
        [_, _, _, _] => {
            let bytes: [u8; 16] = words.concat().try_into().ok()?;
            IpAddr::from(Ipv6Addr::from(bytes)).to_canonical()
        }
        _ => return None,
    };
    Some(SocketAddr::new(
        address,
        u16::from_str_radix(port, 16).ok()?,
    ))
}

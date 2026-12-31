use std::net::IpAddr;
use std::time::Duration;

use tokio::net::lookup_host;

use super::ssh::Ssh;

const LOOK_WAIT: Duration = Duration::from_secs(5);
const HOPS_MAX: usize = 8;
const SSH_PORT: u16 = 22;

pub(super) async fn public_host(ssh: &Ssh, address: &str) -> Option<String> {
    tokio::time::timeout(LOOK_WAIT, first_public(ssh, address))
        .await
        .ok()
        .flatten()
}

async fn first_public(ssh: &Ssh, address: &str) -> Option<String> {
    let mut waiting = vec![address.to_owned()];
    for _ in 0..HOPS_MAX {
        let route = Route::read(&ssh.resolved(&waiting.pop()?).await?);
        if let Some(host) = route.host
            && looks_public(&host).await
        {
            return Some(host);
        }
        waiting.extend(route.hops);
    }
    None
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Route {
    host: Option<String>,
    hops: Vec<String>,
}

impl Route {
    fn read(settings: &str) -> Self {
        let mut route = Self::default();
        for (name, value) in settings.lines().filter_map(|line| line.split_once(' ')) {
            match name {
                "hostname" => {
                    let host = value.trim_start_matches('[').trim_end_matches(']');
                    route.host = Some(host.to_owned());
                }
                "proxyjump" if value != "none" => {
                    route.hops = value.split(',').map(jump_address).collect();
                }
                _ => {}
            }
        }
        route
    }
}

fn jump_address(hop: &str) -> String {
    if hop.contains("://") {
        hop.to_owned()
    } else {
        format!("ssh://{hop}")
    }
}

async fn looks_public(host: &str) -> bool {
    let Ok(found) = lookup_host((host, SSH_PORT)).await else {
        return false;
    };
    let mut addresses = found.map(|address| address.ip()).peekable();
    addresses.peek().is_some() && addresses.all(|address| !is_private(address))
}

fn is_private(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => {
            let [first, second, ..] = address.octets();
            address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_unspecified()
                || first == 100 && (64..128).contains(&second)
        }
        IpAddr::V6(address) => {
            address.is_loopback()
                || address.is_unspecified()
                || address.is_unique_local()
                || address.is_unicast_link_local()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Route, is_private};
    #[cfg(unix)]
    use crate::computers::ssh::SshSetup;

    #[test]
    fn only_addresses_of_private_networks_and_this_computer_are_private() {
        for (address, private) in [
            ("10.1.2.3", true),
            ("192.168.1.20", true),
            ("172.16.0.1", true),
            ("172.31.255.1", true),
            ("172.32.0.1", false),
            ("100.64.0.1", true),
            ("100.127.255.1", true),
            ("100.128.0.1", false),
            ("169.254.1.1", true),
            ("127.0.0.1", true),
            ("203.0.113.7", false),
            ("::1", true),
            ("fe80::1", true),
            ("fd12:3456::1", true),
            ("2001:db8::1", false),
            ("::ffff:192.168.1.20", true),
            ("::ffff:203.0.113.7", false),
        ] {
            assert_eq!(is_private(address.parse().unwrap()), private, "{address}");
        }
    }

    #[test]
    fn the_host_and_every_hop_are_read_from_what_ssh_resolved() {
        let route = Route::read(
            "user me\nhostname [2001:db8::1]\nproxyjump me@one:2222,ssh://two\nport 22\n",
        );
        assert_eq!(route.host.as_deref(), Some("2001:db8::1"));
        assert_eq!(route.hops, ["ssh://me@one:2222", "ssh://two"]);
        assert!(
            Route::read("hostname box\nproxyjump none\n")
                .hops
                .is_empty()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_public_host_is_found_also_behind_a_name_or_on_the_way() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(
            &config,
            "Host open\n  HostName 203.0.113.7\nHost behind\n  HostName 192.168.1.20\n  ProxyJump me@open:2222\nHost home\n  HostName 192.168.1.20\n",
        )
        .unwrap();
        let setup = SshSetup {
            program: "ssh".into(),
            user_config: Some(config),
            system_config: None,
            folder: dir.path().join("computers"),
        };
        let ssh = setup.ready().await.unwrap();
        for (address, public) in [
            ("open", Some("203.0.113.7")),
            ("behind", Some("203.0.113.7")),
            ("home", None),
            ("me@203.0.113.9", Some("203.0.113.9")),
        ] {
            let found = super::public_host(&ssh, address).await;
            assert_eq!(found.as_deref(), public, "{address}");
        }
    }
}

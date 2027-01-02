use std::net::IpAddr;
use std::time::Duration;

use tokio::net::lookup_host;

use super::ssh::SshSetup;

const LOOK_WAIT: Duration = Duration::from_secs(5);
const SSH_PORT: u16 = 22;

pub(super) async fn public_host(setup: &SshSetup, address: &str) -> Option<String> {
    tokio::time::timeout(LOOK_WAIT, resolved_public(setup, address))
        .await
        .ok()
        .flatten()
}

async fn resolved_public(setup: &SshSetup, address: &str) -> Option<String> {
    let settings = setup.ready(address).await.ok()?.resolved(address).await?;
    let host = host_name(&settings)?;
    looks_public(host).await.then(|| host.to_owned())
}

fn host_name(settings: &str) -> Option<&str> {
    settings
        .lines()
        .find_map(|line| line.strip_prefix("hostname "))
        .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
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
    use super::{host_name, is_private};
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
    fn the_host_is_read_from_what_ssh_resolved_without_brackets() {
        let host = host_name("user me\nhostname [2001:db8::1]\nport 22\n");
        assert_eq!(host, Some("2001:db8::1"));
        assert_eq!(host_name("user me\n"), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_host_that_the_address_leads_to_is_checked() {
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
            remote_access: crate::RemoteAccess::only_from(dir.path().join("policy.json")),
        };
        for (address, public) in [
            ("open", Some("203.0.113.7")),
            ("behind", None),
            ("home", None),
            ("me@203.0.113.9", Some("203.0.113.9")),
        ] {
            let found = super::public_host(&setup, address).await;
            assert_eq!(found.as_deref(), public, "{address}");
        }
    }
}

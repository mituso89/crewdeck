use std::net::IpAddr;
use std::sync::Arc;

use crewdeck_git::{OriginAddress, OriginScheme};
use crewdeck_store::Store;
use crewdeck_types::{CodeHost, CodeHostKind, Keys, SecretText};
use url::Url;

use crate::{Error, Result};

const GITLAB_COM: &str = "gitlab.com";
const GITHUB_COM: &str = "github.com";
pub const CODE_HOST_ADDRESS_MAX_CHARS: usize = 100;

#[derive(Debug, Clone)]
pub(crate) struct Connections {
    store: Arc<Store>,
    pub(crate) keys: Keys,
}

#[derive(Debug)]
pub(crate) struct Connection {
    pub(crate) address: String,
    pub(crate) token: SecretText,
}

impl Connections {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            keys: Keys::default(),
        }
    }

    pub(crate) async fn project_at(
        &self,
        origin: &OriginAddress,
    ) -> Result<(CodeHostKind, String)> {
        let found = self.saved().await?.into_iter().find_map(|host| {
            let path = project_path(&host.address, origin)?;
            Some((host, path))
        });
        let (host, path) = found.ok_or_else(|| {
            let address = shown_origin(origin);
            if address == GITLAB_COM {
                Error::NotConnected { address }
            } else {
                Error::UnknownHost { address }
            }
        })?;
        self.keys.key(&host.key).await?;
        Ok((host.kind, format!("{}/{path}", web_address(&host.address))))
    }

    pub(crate) async fn of_page(&self, page: &str) -> Result<Connection> {
        let host = self
            .saved()
            .await?
            .into_iter()
            .filter(|host| {
                page.strip_prefix(&web_address(&host.address))
                    .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|host| host.address.len())
            .ok_or_else(|| Error::NotConnected {
                address: page_server(page).to_owned(),
            })?;
        Ok(Connection {
            token: self.keys.key(&host.key).await?,
            address: host.address,
        })
    }

    async fn saved(&self) -> Result<Vec<CodeHost>> {
        let store = Arc::clone(&self.store);
        Ok(tokio::task::spawn_blocking(move || store.reader()?.code_hosts()).await??)
    }
}

pub fn code_host_address(text: &str) -> Result<String> {
    let refused = |reason: String| Error::BadAddress(reason);
    let text = text.trim();
    if text.is_empty() {
        return Err(refused("write the address of the server first".to_owned()));
    }
    let full = if text.contains("://") {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    let not_an_address = || {
        refused(format!(
            "`{}` is not the address of a server; write it like gitlab.example.com",
            crate::text::command_message(text)
        ))
    };
    let url = Url::parse(&full).ok().ok_or_else(not_an_address)?;
    let host = url.host_str().ok_or_else(not_an_address)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(not_an_address());
    }
    let port = url
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    let server = format!("{host}{port}");
    let scheme = match url.scheme() {
        "https" => "",
        "http" if is_this_computer(host) => "http://",
        "http" => {
            return Err(refused(format!(
                "crewdeck sends an access token only over https, so it cannot use http://{server}"
            )));
        }
        _ => return Err(not_an_address()),
    };
    if host == GITHUB_COM {
        return Err(refused(
            "github.com needs no token here; crewdeck uses the GitHub command line program `gh` with your own sign-in".to_owned(),
        ));
    }
    let folder = if host == GITLAB_COM {
        ""
    } else {
        url.path().trim_end_matches('/')
    };
    let address = format!("{scheme}{server}{folder}");
    let found = address.chars().count();
    if found > CODE_HOST_ADDRESS_MAX_CHARS {
        return Err(refused(format!(
            "the address can have at most {CODE_HOST_ADDRESS_MAX_CHARS} characters; this one has {found}"
        )));
    }
    Ok(address)
}

pub(crate) fn web_address(address: &str) -> String {
    if address.contains("://") {
        address.to_owned()
    } else {
        format!("https://{address}")
    }
}

pub(crate) fn is_this_computer(host: &str) -> bool {
    host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn project_path(address: &str, origin: &OriginAddress) -> Option<String> {
    let server = Url::parse(&web_address(address)).ok()?;
    if server.host_str() != Some(origin.host.as_str()) {
        return None;
    }
    let (scheme, default_port) = match origin.scheme {
        OriginScheme::Ssh => return Some(origin.path.clone()),
        OriginScheme::Https => ("https", 443),
        OriginScheme::Http => ("http", 80),
    };
    let port = origin.port.unwrap_or(default_port);
    if server.scheme() != scheme || server.port_or_known_default() != Some(port) {
        return None;
    }
    let folder = server.path().trim_matches('/');
    if folder.is_empty() {
        return Some(origin.path.clone());
    }
    origin
        .path
        .strip_prefix(folder)?
        .strip_prefix('/')
        .map(str::to_owned)
}

fn shown_origin(origin: &OriginAddress) -> String {
    let host = &origin.host;
    let port = origin
        .port
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    match origin.scheme {
        OriginScheme::Ssh => host.clone(),
        OriginScheme::Https => format!("{host}{port}"),
        OriginScheme::Http => format!("http://{host}{port}"),
    }
}

fn page_server(page: &str) -> &str {
    let rest = page.split_once("://").map_or(page, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(scheme: OriginScheme, host: &str, port: Option<u16>, path: &str) -> OriginAddress {
        OriginAddress {
            scheme,
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        }
    }

    #[test]
    fn an_address_is_kept_in_one_short_form() {
        for (text, expected) in [
            ("gitlab.com", "gitlab.com"),
            (" https://GitLab.com/ ", "gitlab.com"),
            ("https://gitlab.com/acme/demo", "gitlab.com"),
            ("gitlab.example.test:8443", "gitlab.example.test:8443"),
            ("https://example.test/gitlab/", "example.test/gitlab"),
            ("https://gitlab.example.test:443", "gitlab.example.test"),
            ("http://localhost:8080", "http://localhost:8080"),
            ("http://127.0.0.1:8080/", "http://127.0.0.1:8080"),
            ("http://[::1]:8080", "http://[::1]:8080"),
        ] {
            assert_eq!(code_host_address(text).unwrap(), expected, "{text}");
        }
    }

    #[test]
    fn an_address_that_cannot_be_used_is_refused_with_the_reason() {
        let long = format!("{}.test", "a".repeat(CODE_HOST_ADDRESS_MAX_CHARS));
        for (text, reason) in [
            ("  ", "write the address"),
            ("not an address", "is not the address of a server"),
            (
                "ftp://gitlab.example.test",
                "is not the address of a server",
            ),
            (
                "https://me:secret@gitlab.example.test",
                "is not the address",
            ),
            ("https://gitlab.example.test?token=1", "is not the address"),
            ("http://gitlab.example.test", "only over https"),
            ("github.com", "needs no token here"),
            (long.as_str(), "at most 100 characters"),
        ] {
            let error = code_host_address(text).unwrap_err().to_string();
            assert!(error.contains(reason), "{text}: {error}");
            assert!(!error.contains("secret"), "{error}");
        }
    }

    #[test]
    fn a_project_is_found_only_by_an_origin_on_its_own_server() {
        use OriginScheme::{Http, Https, Ssh};
        for (address, origin, expected) in [
            (
                "gitlab.com",
                origin(Https, "gitlab.com", None, "acme/tools/demo"),
                Some("acme/tools/demo"),
            ),
            (
                "gitlab.com",
                origin(Ssh, "gitlab.com", None, "acme/demo"),
                Some("acme/demo"),
            ),
            (
                "example.test:8443",
                origin(Ssh, "example.test", Some(2222), "acme/demo"),
                Some("acme/demo"),
            ),
            (
                "example.test:8443",
                origin(Https, "example.test", Some(8443), "acme/demo"),
                Some("acme/demo"),
            ),
            (
                "example.test:8443",
                origin(Https, "example.test", None, "acme/demo"),
                None,
            ),
            (
                "example.test",
                origin(Http, "example.test", None, "acme/demo"),
                None,
            ),
            (
                "example.test:8443",
                origin(Http, "example.test", Some(9000), "acme/demo"),
                None,
            ),
            (
                "example.test:8443",
                origin(Http, "example.test", Some(8443), "acme/demo"),
                None,
            ),
            (
                "http://localhost:8080",
                origin(Http, "localhost", Some(8080), "acme/demo"),
                Some("acme/demo"),
            ),
            (
                "http://localhost",
                origin(Http, "localhost", None, "acme/demo"),
                Some("acme/demo"),
            ),
            (
                "http://localhost:8080",
                origin(Http, "localhost", None, "acme/demo"),
                None,
            ),
            (
                "http://localhost:8080",
                origin(Https, "localhost", Some(8080), "acme/demo"),
                None,
            ),
            (
                "example.test/gitlab",
                origin(Https, "example.test", None, "gitlab/acme/demo"),
                Some("acme/demo"),
            ),
            (
                "example.test/gitlab",
                origin(Https, "example.test", None, "gitlab-old/acme/demo"),
                None,
            ),
            (
                "gitlab.com",
                origin(Https, "gitlab.com.example.test", None, "acme/demo"),
                None,
            ),
        ] {
            let found = project_path(address, &origin);
            assert_eq!(found.as_deref(), expected, "{address} {origin:?}");
        }
    }
}

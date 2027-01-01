use crewdeck_git::{OriginAddress, OriginScheme};
use percent_encoding::percent_decode_str;
use url::Url;

use crate::connection::web_address;
use crate::web::encoded;

const HOST: &str = "dev.azure.com";
const OLD_HOST: &str = ".visualstudio.com";
const SSH_HOSTS: [&str; 2] = ["ssh.dev.azure.com", "vs-ssh.visualstudio.com"];
const OLD_COLLECTION: &str = "DefaultCollection";
const REPOSITORY_PATH: &str = "/_git/";
const REQUEST_PATH: &str = "/pullrequest/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Repository {
    pub(crate) organization: String,
    pub(super) project: String,
    pub(super) name: String,
}

impl Repository {
    pub(crate) fn from_origin(origin: &OriginAddress) -> Option<Self> {
        let path = origin.path.split('/').collect::<Vec<_>>();
        let (organization, path) = match origin.scheme {
            OriginScheme::Ssh => {
                let ["v3", organization, project, name] = path.as_slice() else {
                    return None;
                };
                SSH_HOSTS.contains(&origin.host.as_str()).then_some(())?;
                return Self::new(cloud(organization)?, project, name);
            }
            OriginScheme::Https if matches!(origin.port, None | Some(443)) => {
                match origin.host.strip_suffix(OLD_HOST) {
                    Some(organization) => (cloud(organization)?, path.as_slice()),
                    None if origin.host == HOST => {
                        let (organization, rest) = path.split_first()?;
                        (cloud(organization)?, rest)
                    }
                    None => return None,
                }
            }
            _ => return None,
        };
        let path = match path {
            [first, rest @ ..] if first.eq_ignore_ascii_case(OLD_COLLECTION) => rest,
            path => path,
        };
        match path {
            ["_git", name] => Self::new(organization, name, name),
            [project, "_git", name] => Self::new(organization, project, name),
            _ => None,
        }
    }

    pub(super) fn from_page(organization: &str, page: &str) -> Option<Self> {
        let path = page
            .strip_prefix(&web_address(organization))?
            .strip_prefix('/')?;
        let (project, name) = path.split_once(REPOSITORY_PATH)?;
        Self::new(organization.to_owned(), project, name)
    }

    pub(crate) fn page(&self) -> String {
        format!(
            "{}/{}{REPOSITORY_PATH}{}",
            web_address(&self.organization),
            self.project,
            self.name
        )
    }

    fn new(organization: String, project: &str, name: &str) -> Option<Self> {
        Some(Self {
            organization,
            project: segment(project)?,
            name: segment(name)?,
        })
    }
}

pub(crate) fn is_azure_host(host: &str) -> bool {
    host == HOST || host.ends_with(OLD_HOST) || SSH_HOSTS.contains(&host)
}

pub(crate) fn organization_address(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    if let Some(organization) = host.strip_suffix(OLD_HOST) {
        return cloud(organization);
    }
    (host == HOST).then_some(())?;
    cloud(url.path_segments()?.next()?)
}

pub(crate) fn project_name(url: &Url) -> Option<String> {
    let mut path = url.path_segments()?;
    if url.host_str() == Some(HOST) {
        path.next()?;
    }
    let first = path.next()?;
    let name = if first.eq_ignore_ascii_case(OLD_COLLECTION) {
        path.next()?
    } else {
        first
    };
    let name = percent_decode_str(name).decode_utf8().ok()?.into_owned();
    (is_name(&name) && !name.starts_with('_')).then_some(name)
}

pub(crate) fn is_request_url(url: &str) -> bool {
    split_request_url(url).is_some()
}

pub(super) fn split_request_url(url: &str) -> Option<(&str, u64)> {
    let (page, number) = url.rsplit_once(REQUEST_PATH)?;
    page.contains(REPOSITORY_PATH).then_some(())?;
    Some((page, number.parse().ok()?))
}

pub(super) fn request_url(page: &str, number: u64) -> String {
    format!("{page}{REQUEST_PATH}{number}")
}

fn cloud(organization: &str) -> Option<String> {
    let is_name = !organization.is_empty()
        && organization
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-');
    is_name.then(|| format!("{HOST}/{}", organization.to_ascii_lowercase()))
}

fn segment(text: &str) -> Option<String> {
    let plain = percent_decode_str(text).decode_utf8().ok()?;
    is_name(&plain).then(|| encoded(&plain))
}

fn is_name(plain: &str) -> bool {
    !matches!(plain, "" | "." | "..") && !plain.contains(['/', '\\'])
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
    fn every_known_form_of_an_origin_names_the_same_repository() {
        use OriginScheme::{Https, Ssh};
        for origin in [
            origin(Https, "dev.azure.com", None, "example/Shop/_git/web"),
            origin(Https, "dev.azure.com", Some(443), "Example/Shop/_git/web"),
            origin(Https, "example.visualstudio.com", None, "Shop/_git/web"),
            origin(
                Https,
                "example.visualstudio.com",
                None,
                "DefaultCollection/Shop/_git/web",
            ),
            origin(Ssh, "ssh.dev.azure.com", None, "v3/example/Shop/web"),
            origin(Ssh, "ssh.dev.azure.com", Some(22), "v3/example/Shop/web"),
            origin(Ssh, "vs-ssh.visualstudio.com", None, "v3/example/Shop/web"),
        ] {
            let found = Repository::from_origin(&origin).unwrap();
            assert_eq!(found.organization, "dev.azure.com/example", "{origin:?}");
            assert_eq!(
                found.page(),
                "https://dev.azure.com/example/Shop/_git/web",
                "{origin:?}"
            );
        }
    }

    #[test]
    fn names_with_spaces_and_a_repository_named_like_its_project_are_read() {
        for (path, page) in [
            (
                "example/My%20Shop/_git/My%20Web",
                "https://dev.azure.com/example/My%20Shop/_git/My%20Web",
            ),
            (
                "example/My Shop/_git/web",
                "https://dev.azure.com/example/My%20Shop/_git/web",
            ),
            (
                "example/_git/Shop",
                "https://dev.azure.com/example/Shop/_git/Shop",
            ),
        ] {
            let origin = origin(OriginScheme::Https, "dev.azure.com", None, path);
            let found = Repository::from_origin(&origin).unwrap();
            assert_eq!(found.page(), page);
            assert_eq!(
                Repository::from_page("dev.azure.com/example", page),
                Some(found)
            );
        }
    }

    #[test]
    fn other_origins_are_no_azure_devops_repository() {
        use OriginScheme::{Http, Https, Ssh};
        for origin in [
            origin(Https, "github.com", None, "acme/demo"),
            origin(Https, "gitlab.com", None, "acme/Shop/_git/web"),
            origin(Https, "dev.azure.com.example.test", None, "a/Shop/_git/web"),
            origin(Https, "a.b.visualstudio.com", None, "Shop/_git/web"),
            origin(Https, "dev.azure.com", Some(8443), "example/Shop/_git/web"),
            origin(Http, "dev.azure.com", None, "example/Shop/_git/web"),
            origin(Http, "127.0.0.1", Some(8080), "example/Shop/_git/web"),
            origin(Https, "dev.azure.com", None, "example/Shop"),
            origin(Https, "dev.azure.com", None, "example/%2e%2e/_git/web"),
            origin(Https, "dev.azure.com", None, "example/a%2Fb/_git/web"),
            origin(Https, "dev.azure.com", None, "example/a/b/_git/web"),
            origin(
                Https,
                "dev.azure.com",
                None,
                "example/Shop/_git/web/pullrequest/7",
            ),
            origin(Ssh, "dev.azure.com", None, "v3/example/Shop/web"),
            origin(Ssh, "ssh.dev.azure.com", None, "example/Shop/web"),
        ] {
            assert_eq!(Repository::from_origin(&origin), None, "{origin:?}");
        }
    }

    #[test]
    fn only_the_address_of_an_azure_pull_request_is_one() {
        let url = request_url("https://dev.azure.com/example/My%20Shop/_git/web", 12);
        assert_eq!(
            url,
            "https://dev.azure.com/example/My%20Shop/_git/web/pullrequest/12"
        );
        assert_eq!(
            split_request_url(&url),
            Some(("https://dev.azure.com/example/My%20Shop/_git/web", 12))
        );
        for url in [
            "https://github.com/acme/demo/pull/12",
            "https://gitlab.com/acme/demo/-/merge_requests/12",
            "https://gitlab.com/acme/demo/pullrequest/12",
            "https://dev.azure.com/example/Shop/_git/web",
            "https://dev.azure.com/example/Shop/_git/web/pullrequest/new",
        ] {
            assert!(!is_request_url(url), "{url}");
        }
    }
}

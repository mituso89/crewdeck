use crate::process::argv;
use crate::{Error, Git, Result, stdout_line, without_credentials};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginAddress {
    pub scheme: OriginScheme,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginScheme {
    Http,
    Https,
    Ssh,
}

impl Git {
    pub async fn origin_address(&self) -> Result<OriginAddress> {
        let output = self
            .execute(&self.repo, argv!["config", "--get", "remote.origin.url"])
            .await?;
        if !output.status.success() {
            return Err(Error::NoOriginRemote);
        }
        let url = stdout_line(output)?;
        OriginAddress::parse(&url).ok_or_else(|| Error::UnsupportedOrigin {
            url: without_credentials(&url),
        })
    }
}

impl OriginAddress {
    fn parse(url: &str) -> Option<Self> {
        let url = url.trim();
        let Some((scheme, rest)) = url.split_once("://") else {
            return Self::parse_short_ssh(url);
        };
        let scheme = match scheme.to_ascii_lowercase().as_str() {
            "https" => OriginScheme::Https,
            "http" => OriginScheme::Http,
            "ssh" | "git+ssh" => OriginScheme::Ssh,
            _ => return None,
        };
        let (authority, path) = rest.split_once('/')?;
        let server = authority.rsplit('@').next()?;
        let (host, port) = match server.rsplit_once(':') {
            Some((host, port)) if !port.contains(']') => (host, Some(port.parse().ok()?)),
            _ => (server, None),
        };
        Self::new(scheme, host, port, path)
    }

    fn parse_short_ssh(url: &str) -> Option<Self> {
        let (server, path) = url.split_once(':')?;
        let (user, host) = server.split_once('@')?;
        if user.is_empty() || server.contains(['/', '\\']) {
            return None;
        }
        Self::new(OriginScheme::Ssh, host, None, path)
    }

    fn new(scheme: OriginScheme, host: &str, port: Option<u16>, path: &str) -> Option<Self> {
        let path = path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let is_plain = !path.contains(['?', '#', '\\'])
            && path.split('/').all(|part| !matches!(part, "" | "." | ".."));
        (!host.is_empty() && is_plain).then(|| Self {
            scheme,
            host: host.to_ascii_lowercase(),
            port,
            path: path.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{OriginAddress, OriginScheme};

    #[test]
    fn every_usual_form_of_an_origin_is_understood() {
        use OriginScheme::{Http, Https, Ssh};
        for (url, scheme, host, port, path) in [
            (
                "https://gitlab.com/acme/demo.git",
                Https,
                "gitlab.com",
                None,
                "acme/demo",
            ),
            (
                "https://me:secret@GitLab.example.test:8443/acme/tools/demo/",
                Https,
                "gitlab.example.test",
                Some(8443),
                "acme/tools/demo",
            ),
            (
                "http://127.0.0.1:8080/acme/demo",
                Http,
                "127.0.0.1",
                Some(8080),
                "acme/demo",
            ),
            ("http://[::1]/acme/demo", Http, "[::1]", None, "acme/demo"),
            (
                "https://example@dev.azure.com/example/My%20Shop/_git/web",
                Https,
                "dev.azure.com",
                None,
                "example/My%20Shop/_git/web",
            ),
            (
                "git@gitlab.com:acme/tools/demo.git",
                Ssh,
                "gitlab.com",
                None,
                "acme/tools/demo",
            ),
            (
                "ssh://git@gitlab.example.test:2222/acme/demo.git",
                Ssh,
                "gitlab.example.test",
                Some(2222),
                "acme/demo",
            ),
        ] {
            let expected = OriginAddress {
                scheme,
                host: host.to_owned(),
                port,
                path: path.to_owned(),
            };
            assert_eq!(OriginAddress::parse(url), Some(expected), "{url}");
        }
    }

    #[test]
    fn a_folder_or_a_strange_address_is_no_origin_address() {
        for url in [
            "",
            "/srv/git/demo.git",
            "../demo",
            r"C:\code\demo",
            "file:///srv/git/demo.git",
            "https://gitlab.com",
            "https://gitlab.com/",
            "https:///acme/demo",
            "https://gitlab.com:port/acme/demo",
            "https://gitlab.com/acme/../demo",
            "https://gitlab.com/acme//demo",
            "https://gitlab.com/acme/demo?ref=main",
            "@gitlab.com:acme/demo",
        ] {
            assert_eq!(OriginAddress::parse(url), None, "{url}");
        }
    }
}

use std::error::Error as _;
use std::time::Duration;

use crewdeck_types::{KeyLink, SecretText};
use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;
use url::{Host, Url};

use crate::{Error, Result, WebhookHeaders};

const ANSWER_WAIT: Duration = Duration::from_secs(15);
const SIGNING_KEY_SERVICE: &str = "Webhook signing key";

#[must_use]
pub fn signing_key_link(address: &KeyLink) -> KeyLink {
    KeyLink {
        service: SIGNING_KEY_SERVICE.to_owned(),
        name: address.name.clone(),
    }
}

pub fn check_address(address: &SecretText) -> Result<()> {
    parsed(address).map(|_| ())
}

struct Address {
    url: Url,
    on_this_computer: bool,
}

#[expect(
    clippy::map_err_ignore,
    reason = "the parse error can repeat a part of the secret address"
)]
fn parsed(address: &SecretText) -> Result<Address> {
    let url = Url::parse(address.reveal().trim()).map_err(|_| Error::Address)?;
    let on_this_computer = match url.host() {
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err(Error::Address),
    };
    match url.scheme() {
        "https" => {}
        "http" if on_this_computer => {}
        "http" => return Err(Error::AddressNotSafe),
        _ => return Err(Error::Address),
    }
    Ok(Address {
        url,
        on_this_computer,
    })
}

pub(crate) struct Delivery {
    pub(crate) address: SecretText,
    pub(crate) headers: Option<WebhookHeaders>,
    pub(crate) body: String,
}

pub(crate) struct Sender {
    outside: reqwest::Client,
    this_computer: reqwest::Client,
}

fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .timeout(ANSWER_WAIT)
        .user_agent("crewdeck")
}

impl Sender {
    pub(crate) fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            outside: client().build()?,
            this_computer: client().no_proxy().build()?,
        })
    }

    pub(crate) async fn send(&self, delivery: Delivery) -> Result<(), String> {
        let address = parsed(&delivery.address).map_err(|error| error.to_string())?;
        let client = if address.on_this_computer {
            &self.this_computer
        } else {
            &self.outside
        };
        let mut request = client
            .post(address.url)
            .header(CONTENT_TYPE, "application/json")
            .body(delivery.body);
        for (name, value) in delivery.headers.iter().flat_map(WebhookHeaders::pairs) {
            request = request.header(name, value);
        }
        let answer = request.send().await.map_err(|error| no_answer(&error))?;
        let status = answer.status();
        if status.is_success() {
            Ok(())
        } else if status.is_redirection() {
            Err(format!(
                "the service answered {status}, and crewdeck does not follow redirects"
            ))
        } else {
            Err(format!("the service answered {status}"))
        }
    }
}

fn no_answer(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return format!(
            "the service did not answer within {} seconds",
            ANSWER_WAIT.as_secs()
        );
    }
    let mut cause = error.source();
    while let Some(deeper) = cause.and_then(std::error::Error::source) {
        cause = Some(deeper);
    }
    let cause = cause.map_or_else(|| "no reason was given".to_owned(), ToString::to_string);
    format!("the service could not be reached: {cause}")
}

#[cfg(test)]
mod tests {
    use crewdeck_types::SecretText;

    use super::check_address;

    #[test]
    fn only_https_leaves_this_computer() {
        for (address, allowed) in [
            ("https://hooks.example.test/T0/secret", true),
            (" https://hooks.example.test/T0/secret\n", true),
            ("http://localhost:8080/hook", true),
            ("http://127.0.0.1:8080/hook", true),
            ("http://[::1]:8080/hook", true),
            ("http://hooks.example.test/T0/secret", false),
            ("http://localhost.example.test/hook", false),
            ("http://192.168.0.7/hook", false),
            ("ftp://hooks.example.test/T0/secret", false),
            ("hooks.example.test/T0/secret", false),
        ] {
            let checked = check_address(&SecretText::new(address.to_owned()));
            assert_eq!(checked.is_ok(), allowed, "{address}");
            if let Err(error) = checked {
                assert!(!error.to_string().contains("secret"), "{error}");
            }
        }
    }
}

use std::sync::Arc;

use crewdeck_store::{Reader, Store};
use crewdeck_types::{
    CodeHost, CodeHostId, CodeHostKind, CodeHostToken, CodeHostView, CommandError, KeyLink,
    SaveCodeHost, SecretText, ServiceKey,
};

use crate::service_keys::has_label;
use crate::{ServiceKeyError, ServiceKeys, command_error, read};

pub struct CodeHosts {
    store: Arc<Store>,
    keys: Arc<ServiceKeys>,
    changing: tokio::sync::Mutex<()>,
}

impl CodeHosts {
    #[must_use]
    pub fn new(store: Arc<Store>, keys: Arc<ServiceKeys>) -> Self {
        Self {
            store,
            keys,
            changing: tokio::sync::Mutex::default(),
        }
    }

    pub async fn list(&self) -> Result<Vec<CodeHostView>, CommandError> {
        let hosts = read(&self.store, Reader::code_hosts).await?;
        if hosts.is_empty() {
            return Ok(Vec::new());
        }
        let keys = self.keys.list().await?;
        Ok(hosts.into_iter().map(|host| view(host, &keys)).collect())
    }

    pub async fn save(&self, input: SaveCodeHost) -> Result<(), CommandError> {
        let address = crewdeck_forge::code_host_address(input.kind, &input.address)
            .map_err(|error| forge_error(&error))?;
        let token = SecretText::new(input.token.reveal().trim().to_owned());
        if token.reveal().is_empty() {
            return Err(ServiceKeyError::Empty("access token").into());
        }
        crewdeck_forge::check_code_host_token(input.kind, &address, &token)
            .await
            .map_err(|error| not_saved(&error, input.kind, &address))?;
        let link = KeyLink {
            service: input.kind.name().to_owned(),
            name: address.clone(),
        };
        let _changing = self.changing.lock().await;
        self.keys.save_linked(&link, token).await?;
        self.store
            .writer()
            .save_code_host(input.kind, address, link)
            .await
            .map_err(|error| command_error(&error))?;
        Ok(())
    }

    pub async fn remove(&self, id: CodeHostId) -> Result<(), CommandError> {
        let _changing = self.changing.lock().await;
        let host = read(&self.store, move |reader| reader.code_host(id)).await?;
        self.keys.delete_linked(&host.key).await?;
        self.store
            .writer()
            .delete_code_host(id)
            .await
            .map_err(|error| command_error(&error))
    }
}

fn view(host: CodeHost, keys: &[ServiceKey]) -> CodeHostView {
    let key = keys
        .iter()
        .find(|key| has_label(key, &host.key.service, &host.key.name));
    CodeHostView {
        id: host.id,
        address: host.address,
        kind: host.kind,
        token: match key {
            None => CodeHostToken::Missing,
            Some(key) => match &key.only_in_memory {
                Some(reason) => CodeHostToken::OnlyInMemory {
                    reason: reason.clone(),
                },
                None => CodeHostToken::Saved {
                    updated_at_ms: key.updated_at_ms,
                },
            },
        },
    }
}

fn not_saved(error: &crewdeck_forge::Error, kind: CodeHostKind, address: &str) -> CommandError {
    let host = kind.name();
    let message = match error {
        crewdeck_forge::Error::TokenRefused { .. } => {
            format!("{host} at {address} does not accept this access token")
        }
        crewdeck_forge::Error::NotFoundOnHost { .. }
        | crewdeck_forge::Error::MalformedAnswer { .. } => match kind {
            CodeHostKind::GitLab => format!("{address} does not answer like a GitLab server"),
            CodeHostKind::AzureDevOps => {
                format!(
                    "Azure DevOps has no organization at {address}, or does not show it with this access token"
                )
            }
        },
        crewdeck_forge::Error::Redirected { to, .. } => {
            format!(
                "{address} sends crewdeck on to {to}; use the address of the {host} server itself"
            )
        }
        error => error.to_string(),
    };
    CommandError {
        message: format!("{message}; nothing was saved"),
    }
}

fn forge_error(error: &crewdeck_forge::Error) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crewdeck_hooks::{
    Folders, HookDriver, SigningKey, check_address, check_command, signing_key_link, start_hooks,
};
use crewdeck_store::{HookError, NewHook, Reader, Store};
use crewdeck_types::{
    AddHook, AddServiceKey, AddedHook, CommandError, Hook, HookId, HookKind, KeyLink, ProjectId,
    SecretText, ServiceKey, SetHookEnabled,
};

use crate::service_keys::{has_label, is_same_label};
use crate::{ServiceKeyError, ServiceKeys, command_error, read, remove_project};

const RUNS_SHOWN: i64 = 3;

#[derive(Debug, thiserror::Error)]
pub enum HookServiceError {
    #[error(transparent)]
    Hook(#[from] HookError),
    #[error(transparent)]
    Check(#[from] crewdeck_hooks::Error),
    #[error(transparent)]
    Key(#[from] ServiceKeyError),
    #[error("paste the address the messages go to")]
    AddressMissing,
    #[error("this kind of hook runs a program on this computer, so it takes no address")]
    AddressNotUsed,
    #[error("this kind of hook sends a message, so it takes no program")]
    CommandNotUsed,
    #[error(
        "the hook is deleted, but its saved address is still in this computer's key store; delete it in Settings > Service keys: {0}"
    )]
    KeyLeft(ServiceKeyError),
    #[error("{0}")]
    Store(String),
}

impl From<CommandError> for HookServiceError {
    fn from(error: CommandError) -> Self {
        Self::Store(error.message)
    }
}

impl From<crewdeck_store::Error> for HookServiceError {
    fn from(error: crewdeck_store::Error) -> Self {
        Self::Store(command_error(&error).message)
    }
}

impl From<HookServiceError> for CommandError {
    fn from(error: HookServiceError) -> Self {
        Self {
            message: error.to_string(),
        }
    }
}

struct SavedKeys {
    address: KeyLink,
    signing_key: Option<String>,
    saved: Vec<ServiceKey>,
}

pub struct Hooks {
    store: Arc<Store>,
    keys: Arc<ServiceKeys>,
    data_dir: PathBuf,
}

fn address_service(kind: HookKind) -> &'static str {
    match kind {
        HookKind::Slack => "Slack webhook",
        HookKind::Teams => "Teams webhook",
        HookKind::Webhook | HookKind::Script | HookKind::BeforeStart => "Webhook",
    }
}

fn links(hook: &Hook) -> Vec<KeyLink> {
    let Some(address) = &hook.key else {
        return Vec::new();
    };
    let signing = (hook.kind == HookKind::Webhook).then(|| signing_key_link(address));
    std::iter::once(address.clone()).chain(signing).collect()
}

fn find<'a>(keys: &'a [ServiceKey], link: &KeyLink) -> Option<&'a ServiceKey> {
    keys.iter()
        .find(|key| has_label(key, &link.service, &link.name))
}

fn key_problem(hook: &Hook, keys: &[ServiceKey]) -> Option<String> {
    let found = links(hook)
        .iter()
        .map(|link| find(keys, link))
        .collect::<Vec<_>>();
    if found.iter().any(Option::is_none) {
        return Some(
            "Its address or signing key is no longer saved, so nothing can be sent. Delete the hook and add it again."
                .to_owned(),
        );
    }
    let reason = found
        .into_iter()
        .flatten()
        .find_map(|key| key.only_in_memory.as_deref())?;
    Some(format!(
        "Its address is kept only until crewdeck quits, because this computer's key store could not be used: {reason}."
    ))
}

impl Hooks {
    #[must_use]
    pub fn new(store: Arc<Store>, keys: Arc<ServiceKeys>, data_dir: &Path) -> Self {
        Self {
            store,
            keys,
            data_dir: data_dir.to_path_buf(),
        }
    }

    #[must_use]
    pub fn start(&self) -> HookDriver {
        let keys = Arc::clone(&self.keys);
        start_hooks(Arc::clone(&self.store), keys, &self.data_dir)
    }

    pub async fn list(&self) -> Result<Vec<Hook>, HookServiceError> {
        let mut hooks = read(&self.store, |reader| reader.hooks(RUNS_SHOWN)).await?;
        let keys = self.keys.list().await?;
        for hook in &mut hooks {
            hook.key_problem = key_problem(hook, &keys);
        }
        Ok(hooks)
    }

    pub async fn add(&self, input: AddHook) -> Result<AddedHook, HookServiceError> {
        let AddHook {
            name,
            project_id,
            kind,
            events,
            address,
            command,
        } = input;
        let mut new = NewHook {
            name,
            project_id,
            kind,
            events,
            command,
            key: None,
        };
        new.name = new.checked_name()?;
        if kind.runs_a_program() {
            if address.is_some() {
                return Err(HookServiceError::AddressNotUsed);
            }
            let command = new.command.clone().unwrap_or_default();
            let data_dir = self.data_dir.clone();
            let folders = read(&self.store, move |reader| Folders::read(reader, &data_dir)).await?;
            check_command(&command, &folders)?;
            return self.save(new, None).await;
        }
        if new.command.is_some() {
            return Err(HookServiceError::CommandNotUsed);
        }
        let address = address.ok_or(HookServiceError::AddressMissing)?;
        if address.reveal().trim().is_empty() {
            return Err(HookServiceError::AddressMissing);
        }
        check_address(&address)?;
        let keys = self.save_keys(kind, &new.name, address).await?;
        new.key = Some(keys.address.clone());
        self.save(new, Some(keys)).await
    }

    pub async fn set_enabled(&self, input: SetHookEnabled) -> Result<Vec<Hook>, HookServiceError> {
        self.store
            .writer()
            .set_hook_enabled(input.hook_id, input.on)
            .await?;
        self.list().await
    }

    pub async fn delete(&self, id: HookId) -> Result<Vec<Hook>, HookServiceError> {
        let hook = read(&self.store, move |reader| reader.hook(id)).await?;
        self.store.writer().delete_hook(id).await?;
        self.delete_keys_of(&hook)
            .await
            .map_err(HookServiceError::KeyLeft)?;
        self.list().await
    }

    pub async fn remove_project(&self, project_id: ProjectId) -> Result<(), CommandError> {
        let hooks = read(&self.store, |reader: &Reader| reader.hooks(0)).await?;
        remove_project(&self.store, &self.data_dir, project_id).await?;
        for hook in hooks
            .iter()
            .filter(|hook| hook.project_id == Some(project_id))
        {
            if let Err(error) = self.delete_keys_of(hook).await {
                eprintln!("crewdeck: the address of a deleted hook is still saved: {error}");
            }
        }
        Ok(())
    }

    async fn save(
        &self,
        new: NewHook,
        keys: Option<SavedKeys>,
    ) -> Result<AddedHook, HookServiceError> {
        let hook = match self.store.writer().add_hook(new).await {
            Ok(hook) => hook,
            Err(error) => {
                for key in keys.iter().flat_map(|keys| &keys.saved) {
                    self.keys.delete(key.id).await?;
                }
                return Err(error.into());
            }
        };
        Ok(AddedHook {
            hook_id: hook.id,
            signing_key: keys.and_then(|keys| keys.signing_key),
            hooks: self.list().await?,
        })
    }

    async fn save_keys(
        &self,
        kind: HookKind,
        name: &str,
        address: SecretText,
    ) -> Result<SavedKeys, HookServiceError> {
        let known = self.keys.list().await?;
        let hooks = read(&self.store, |reader| reader.hooks(0)).await?;
        let used = hooks.iter().flat_map(links).collect::<Vec<_>>();
        let signed = kind == HookKind::Webhook;
        let is_taken = |link: &KeyLink| {
            find(&known, link).is_some()
                || used.iter().any(|used| {
                    is_same_label((&used.service, &used.name), (&link.service, &link.name))
                })
        };
        let is_free =
            |link: &KeyLink| !is_taken(link) && (!signed || !is_taken(&signing_key_link(link)));
        let link = std::iter::once(name.to_owned())
            .chain((2_u64..).map(|number| format!("{name} {number}")))
            .map(|name| KeyLink {
                service: address_service(kind).to_owned(),
                name,
            })
            .find(is_free)
            .ok_or(HookServiceError::AddressMissing)?;
        let saved_address = self.save_key(&link, address).await?;
        if !signed {
            return Ok(SavedKeys {
                address: link,
                signing_key: None,
                saved: vec![saved_address],
            });
        }
        let secret = SigningKey::generate().map(|key| key.to_secret_text());
        let signing = match secret {
            Ok(secret) => self
                .save_key(&signing_key_link(&link), secret.clone())
                .await
                .map(|key| (key, secret))
                .map_err(HookServiceError::from),
            Err(error) => Err(error.into()),
        };
        match signing {
            Ok((key, secret)) => Ok(SavedKeys {
                address: link,
                signing_key: Some(secret.reveal().to_owned()),
                saved: vec![saved_address, key],
            }),
            Err(error) => {
                self.keys.delete(saved_address.id).await?;
                Err(error)
            }
        }
    }

    async fn save_key(
        &self,
        link: &KeyLink,
        value: SecretText,
    ) -> Result<ServiceKey, ServiceKeyError> {
        let KeyLink { service, name } = link.clone();
        self.keys
            .add(AddServiceKey {
                service,
                name,
                value,
            })
            .await
    }

    async fn delete_keys_of(&self, hook: &Hook) -> Result<(), ServiceKeyError> {
        let keys = self.keys.list().await?;
        for link in links(hook) {
            if let Some(key) = find(&keys, &link) {
                self.keys.delete(key.id).await?;
            }
        }
        Ok(())
    }
}

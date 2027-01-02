use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crewdeck_store::{Error as StoreError, Reader, Store};
use crewdeck_types::{
    AddServiceKey, Clock, CommandError, KeyAnswer, KeyLink, KeyRefusal, KeySource,
    ReplaceServiceKey, SecretText, ServiceKey, ServiceKeyId, SystemClock,
};

use crate::secrets::{SecretError, SecretStore};
use crate::{command_error, read};

pub const SERVICE_KEY_MAX_CHARS: usize = 1280;
pub const SERVICE_KEY_NAME_MAX_CHARS: usize = 100;
const _: () = assert!(crewdeck_forge::CODE_HOST_ADDRESS_MAX_CHARS <= SERVICE_KEY_NAME_MAX_CHARS);

#[derive(Debug, thiserror::Error)]
pub enum ServiceKeyError {
    #[error("write the {0} first")]
    Empty(&'static str),
    #[error("the {what} can have at most {max} characters; this one has {found}")]
    TooLong {
        what: &'static str,
        max: usize,
        found: usize,
    },
    #[error(
        "a key is one line of text; this one has a line break or another character that cannot be typed"
    )]
    NotOneLine,
    #[error(
        "there is already a key named {name} for {service}; choose another name, replace that one in Settings > Service keys, or delete it first with crewdeck-cli service-key delete"
    )]
    AlreadySaved { service: String, name: String },
    #[error(
        "the new value could not be saved in this computer's key store, so do not rely on the old one either; try again: {0}"
    )]
    NotReplaced(SecretError),
    #[error("the key could not be deleted from this computer's key store: {0}")]
    NotDeleted(SecretError),
    #[error("this computer's key store could not be read: {0}")]
    NotRead(SecretError),
    #[error(
        "the value of {service} {name} is no longer in this computer's key store; replace it in Settings > Service keys, or delete it and add it again with crewdeck-cli service-key"
    )]
    ValueMissing { service: String, name: String },
    #[error("{0}")]
    Store(String),
}

impl From<StoreError> for ServiceKeyError {
    fn from(error: StoreError) -> Self {
        Self::Store(command_error(&error).message)
    }
}

impl From<CommandError> for ServiceKeyError {
    fn from(error: CommandError) -> Self {
        Self::Store(error.message)
    }
}

impl From<ServiceKeyError> for CommandError {
    fn from(error: ServiceKeyError) -> Self {
        Self {
            message: error.to_string(),
        }
    }
}

struct MemoryKey {
    key: ServiceKey,
    value: SecretText,
}

pub struct ServiceKeys {
    store: Arc<Store>,
    secrets: Arc<dyn SecretStore>,
    memory: Mutex<Vec<MemoryKey>>,
    being_saved: Mutex<Option<ServiceKeyId>>,
    changing: tokio::sync::Mutex<()>,
}

fn entry(id: ServiceKeyId) -> String {
    format!("service-key-{id}")
}

fn one_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn is_same_label(one: (&str, &str), other: (&str, &str)) -> bool {
    one.0.to_lowercase() == other.0.to_lowercase() && one.1.to_lowercase() == other.1.to_lowercase()
}

pub(crate) fn has_label(key: &ServiceKey, service: &str, name: &str) -> bool {
    is_same_label((&key.service, &key.name), (service, name))
}

fn checked_label(what: &'static str, text: &str) -> Result<String, ServiceKeyError> {
    let text = one_spaced(text);
    if text.is_empty() {
        return Err(ServiceKeyError::Empty(what));
    }
    let found = text.chars().count();
    if found > SERVICE_KEY_NAME_MAX_CHARS {
        return Err(ServiceKeyError::TooLong {
            what,
            max: SERVICE_KEY_NAME_MAX_CHARS,
            found,
        });
    }
    Ok(text)
}

fn checked_value(value: &SecretText) -> Result<SecretText, ServiceKeyError> {
    let value = value.reveal().trim();
    if value.is_empty() {
        return Err(ServiceKeyError::Empty("key"));
    }
    if value.chars().any(char::is_control) {
        return Err(ServiceKeyError::NotOneLine);
    }
    let found = value.encode_utf16().count();
    if found > SERVICE_KEY_MAX_CHARS {
        return Err(ServiceKeyError::TooLong {
            what: "key",
            max: SERVICE_KEY_MAX_CHARS,
            found,
        });
    }
    Ok(SecretText::new(value.to_owned()))
}

impl ServiceKeys {
    #[must_use]
    pub(crate) fn secrets(&self) -> Arc<dyn SecretStore> {
        Arc::clone(&self.secrets)
    }

    #[must_use]
    pub fn new(store: Arc<Store>, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            secrets,
            memory: Mutex::default(),
            being_saved: Mutex::default(),
            changing: tokio::sync::Mutex::default(),
        }
    }

    pub async fn list(&self) -> Result<Vec<ServiceKey>, ServiceKeyError> {
        let mut keys = read(&self.store, Reader::service_keys).await?;
        let being_saved = *self.being_saved();
        keys.retain(|key| Some(key.id) != being_saved);
        for held in self.memory().iter() {
            keys.retain(|key| key.id != held.key.id);
            keys.push(held.key.clone());
        }
        keys.sort_by_cached_key(|key| {
            (
                key.service.to_lowercase(),
                key.name.to_lowercase(),
                key.created_at_ms,
            )
        });
        Ok(keys)
    }

    pub async fn add(&self, input: AddServiceKey) -> Result<ServiceKey, ServiceKeyError> {
        let service = checked_label("service", &input.service)?;
        let name = checked_label("name", &input.name)?;
        let value = checked_value(&input.value)?;
        let _changing = self.changing.lock().await;
        if let Some(saved) = self.labelled(&service, &name).await? {
            return Err(ServiceKeyError::AlreadySaved {
                service: saved.service,
                name: saved.name,
            });
        }
        let now = SystemClock.now_ms();
        let key = ServiceKey {
            id: ServiceKeyId::new(),
            service,
            name,
            created_at_ms: now,
            updated_at_ms: now,
            only_in_memory: None,
        };
        self.keep(key, value).await
    }

    pub(crate) async fn save_linked(
        &self,
        link: &KeyLink,
        value: SecretText,
    ) -> Result<(), ServiceKeyError> {
        match self.labelled(&link.service, &link.name).await? {
            Some(key) => {
                self.replace(ReplaceServiceKey {
                    service_key_id: key.id,
                    value,
                })
                .await
            }
            None => self
                .add(AddServiceKey {
                    service: link.service.clone(),
                    name: link.name.clone(),
                    value,
                })
                .await
                .map(|_| ()),
        }
    }

    pub(crate) async fn delete_linked(&self, link: &KeyLink) -> Result<(), ServiceKeyError> {
        match self.labelled(&link.service, &link.name).await? {
            Some(key) => self.delete(key.id).await,
            None => Ok(()),
        }
    }

    pub async fn replace(&self, input: ReplaceServiceKey) -> Result<(), ServiceKeyError> {
        let value = checked_value(&input.value)?;
        let id = input.service_key_id;
        let _changing = self.changing.lock().await;
        let held = self.held(id, |held| held.key.clone());
        if let Some(key) = held {
            let updated_at_ms = SystemClock.now_ms();
            let key = ServiceKey {
                updated_at_ms,
                ..key
            };
            return self.keep(key, value).await.map(|_| ());
        }
        read(&self.store, move |reader| reader.service_key(id)).await?;
        self.ask_secrets(move |secrets| secrets.save(&entry(id), &value))
            .await
            .map_err(ServiceKeyError::NotReplaced)?;
        self.store.writer().mark_service_key_replaced(id).await?;
        Ok(())
    }

    pub async fn delete(&self, id: ServiceKeyId) -> Result<(), ServiceKeyError> {
        let _changing = self.changing.lock().await;
        if self.held(id, |_| ()).is_some() {
            self.memory().retain(|held| held.key.id != id);
            return Ok(());
        }
        read(&self.store, move |reader| reader.service_key(id)).await?;
        self.ask_secrets(move |secrets| secrets.delete(&entry(id)))
            .await
            .map_err(ServiceKeyError::NotDeleted)?;
        self.store.writer().delete_service_key(id).await?;
        Ok(())
    }

    pub async fn value(&self, id: ServiceKeyId) -> Result<SecretText, ServiceKeyError> {
        if let Some(value) = self.held(id, |held| held.value.clone()) {
            return Ok(value);
        }
        let key = read(&self.store, move |reader| reader.service_key(id)).await?;
        self.ask_secrets(move |secrets| secrets.read(&entry(id)))
            .await
            .map_err(ServiceKeyError::NotRead)?
            .ok_or(ServiceKeyError::ValueMissing {
                service: key.service,
                name: key.name,
            })
    }

    async fn labelled(
        &self,
        service: &str,
        name: &str,
    ) -> Result<Option<ServiceKey>, ServiceKeyError> {
        let keys = self.list().await?;
        Ok(keys.into_iter().find(|key| has_label(key, service, name)))
    }

    async fn linked(&self, link: &KeyLink) -> Result<SecretText, KeyRefusal> {
        let unreadable = |error: ServiceKeyError| KeyRefusal::Unreadable {
            link: link.clone(),
            reason: error.to_string(),
        };
        let (service, name) = (one_spaced(&link.service), one_spaced(&link.name));
        let key = self
            .labelled(&service, &name)
            .await
            .map_err(unreadable)?
            .ok_or_else(|| KeyRefusal::Missing(link.clone()))?;
        self.value(key.id).await.map_err(|error| match error {
            ServiceKeyError::ValueMissing { .. } => KeyRefusal::ValueMissing(link.clone()),
            error => unreadable(error),
        })
    }

    async fn keep(
        &self,
        key: ServiceKey,
        value: SecretText,
    ) -> Result<ServiceKey, ServiceKeyError> {
        *self.being_saved() = Some(key.id);
        let kept = self.keep_unlisted(key, value).await;
        *self.being_saved() = None;
        kept
    }

    async fn keep_unlisted(
        &self,
        key: ServiceKey,
        value: SecretText,
    ) -> Result<ServiceKey, ServiceKeyError> {
        let id = key.id;
        let writer = self.store.writer();
        writer.add_service_key(key.clone()).await?;
        let saving = value.clone();
        let saved = self
            .ask_secrets(move |secrets| {
                secrets.save(&entry(id), &saving).inspect_err(|_| {
                    let _ = secrets.delete(&entry(id));
                })
            })
            .await;
        let Err(error) = saved else {
            self.memory().retain(|held| held.key.id != id);
            return Ok(ServiceKey {
                only_in_memory: None,
                ..key
            });
        };
        eprintln!("crewdeck: a service key is kept only until crewdeck quits: {error}");
        writer.delete_service_key(id).await?;
        let key = ServiceKey {
            only_in_memory: Some(error.to_string()),
            ..key
        };
        let mut memory = self.memory();
        memory.retain(|held| held.key.id != id);
        memory.push(MemoryKey {
            key: key.clone(),
            value,
        });
        Ok(key)
    }

    async fn ask_secrets<T, F>(&self, ask: F) -> Result<T, SecretError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
    {
        let secrets = Arc::clone(&self.secrets);
        tokio::task::spawn_blocking(move || ask(secrets.as_ref()))
            .await
            .map_err(|error| SecretError(error.to_string()))?
    }

    fn held<T>(&self, id: ServiceKeyId, take: impl FnOnce(&MemoryKey) -> T) -> Option<T> {
        self.memory()
            .iter()
            .find(|held| held.key.id == id)
            .map(take)
    }

    fn being_saved(&self) -> MutexGuard<'_, Option<ServiceKeyId>> {
        self.being_saved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn memory(&self) -> MutexGuard<'_, Vec<MemoryKey>> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl KeySource for ServiceKeys {
    fn key<'a>(&'a self, link: &'a KeyLink) -> KeyAnswer<'a> {
        Box::pin(self.linked(link))
    }
}

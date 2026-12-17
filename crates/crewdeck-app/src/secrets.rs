use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crewdeck_acp::ApiKey;

pub type Result<T, E = SecretError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("the operating system credential store is unavailable: {0}")]
    Store(String),
}

pub trait SecretStore: Send + Sync {
    fn get(&self) -> Result<Option<ApiKey>, SecretError>;

    fn set(&self, key: &str) -> Result<(), SecretError>;

    fn delete(&self) -> Result<(), SecretError>;
}

const SERVICE: &str = "dev.crewdeck.app";
const USER: &str = "anthropic-api-key";

pub struct OsSecretStore;

impl OsSecretStore {
    fn entry() -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(SERVICE, USER).map_err(|error| SecretError::Store(error.to_string()))
    }
}

impl SecretStore for OsSecretStore {
    fn get(&self) -> Result<Option<ApiKey>, SecretError> {
        match Self::entry()?.get_password() {
            Ok(key) => Ok(Some(ApiKey::new(key))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(SecretError::Store(error.to_string())),
        }
    }

    fn set(&self, key: &str) -> Result<(), SecretError> {
        Self::entry()?
            .set_password(key)
            .map_err(|error| SecretError::Store(error.to_string()))
    }

    fn delete(&self) -> Result<(), SecretError> {
        match Self::entry()?.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(SecretError::Store(error.to_string())),
        }
    }
}

#[derive(Default)]
pub struct MemorySecretStore {
    key: Mutex<Option<ApiKey>>,
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemorySecretStore")
            .field("saved", &lock(&self.key).is_some())
            .finish()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SecretStore for MemorySecretStore {
    fn get(&self) -> Result<Option<ApiKey>, SecretError> {
        Ok(lock(&self.key).clone())
    }

    fn set(&self, key: &str) -> Result<(), SecretError> {
        *lock(&self.key) = Some(ApiKey::new(key));
        Ok(())
    }

    fn delete(&self) -> Result<(), SecretError> {
        *lock(&self.key) = None;
        Ok(())
    }
}

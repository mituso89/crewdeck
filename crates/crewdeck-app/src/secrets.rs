use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

pub type Result<T, E = SecretError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("the operating system credential store is unavailable: {0}")]
    Store(String),
}

pub trait SecretStore: Send + Sync {
    fn has_key(&self) -> Result<bool, SecretError>;

    fn delete(&self) -> Result<(), SecretError>;
}

const USER: &str = "anthropic-api-key";

pub struct OsSecretStore;

impl OsSecretStore {
    fn entry() -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(crewdeck_core::APP_IDENTIFIER, USER)
            .map_err(|error| SecretError::Store(error.to_string()))
    }
}

impl SecretStore for OsSecretStore {
    fn has_key(&self) -> Result<bool, SecretError> {
        match Self::entry()?.get_password() {
            Ok(_) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(error) => Err(SecretError::Store(error.to_string())),
        }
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
    saved: Mutex<bool>,
}

impl MemorySecretStore {
    pub fn set_saved(&self, saved: bool) {
        *lock(&self.saved) = saved;
    }
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemorySecretStore")
            .field("saved", &lock(&self.saved))
            .finish()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SecretStore for MemorySecretStore {
    fn has_key(&self) -> Result<bool, SecretError> {
        Ok(*lock(&self.saved))
    }

    fn delete(&self) -> Result<(), SecretError> {
        *lock(&self.saved) = false;
        Ok(())
    }
}

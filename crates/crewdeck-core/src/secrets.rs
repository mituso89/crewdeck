use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_types::SecretText;

use crate::APP_IDENTIFIER;
use crate::wsl::{
    LocateWindowsProgram, WindowsError, WindowsProgram, ask_windows, find_powershell,
};

pub const LEGACY_ANTHROPIC_KEY: &str = "anthropic-api-key";

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct SecretError(pub String);

pub trait SecretStore: Send + Sync {
    fn save(&self, entry: &str, value: &SecretText) -> Result<(), SecretError>;

    fn read(&self, entry: &str) -> Result<Option<SecretText>, SecretError>;

    fn delete(&self, entry: &str) -> Result<(), SecretError>;
}

#[must_use]
pub fn system_secret_store(inside_wsl: bool) -> Arc<dyn SecretStore> {
    if inside_wsl {
        Arc::new(WindowsSecretStore::new())
    } else {
        Arc::new(KeyringSecretStore)
    }
}

pub struct KeyringSecretStore;

fn keyring_entry(entry: &str) -> Result<keyring::Entry, SecretError> {
    if let Err(error) = keyring::Entry::store_status() {
        return Err(keyring_error(error));
    }
    keyring::Entry::new(APP_IDENTIFIER, entry).map_err(|error| keyring_error(&error))
}

fn keyring_error(error: &keyring::Error) -> SecretError {
    SecretError(error.to_string())
}

impl SecretStore for KeyringSecretStore {
    fn save(&self, entry: &str, value: &SecretText) -> Result<(), SecretError> {
        keyring_entry(entry)?
            .set_password(value.reveal())
            .map_err(|error| keyring_error(&error))
    }

    fn read(&self, entry: &str) -> Result<Option<SecretText>, SecretError> {
        match keyring_entry(entry)?.get_password() {
            Ok(value) => Ok(Some(SecretText::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(keyring_error(&error)),
        }
    }

    fn delete(&self, entry: &str) -> Result<(), SecretError> {
        match keyring_entry(entry)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(keyring_error(&error)),
        }
    }
}

const WINDOWS_SCRIPT: &str = include_str!("credential.ps1");
const WINDOWS_LIMIT: Duration = Duration::from_secs(20);
const EXIT_REFUSED: i32 = 43;
const EXIT_NO_ENTRY: i32 = 44;

pub struct WindowsSecretStore {
    locate: Arc<LocateWindowsProgram>,
    limit: Duration,
}

impl Default for WindowsSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsSecretStore {
    #[must_use]
    pub fn new() -> Self {
        Self::with_program(WINDOWS_LIMIT, || find_powershell(WINDOWS_SCRIPT))
    }

    #[must_use]
    pub fn with_program<F>(limit: Duration, locate: F) -> Self
    where
        F: Fn() -> Result<WindowsProgram, WindowsError> + Send + Sync + 'static,
    {
        Self {
            locate: Arc::new(locate),
            limit,
        }
    }

    fn ask(&self, action: &str, entry: &str, value: &str) -> Result<Option<Vec<u8>>, SecretError> {
        let request = format!("{action}\n{entry}.{APP_IDENTIFIER}\n{value}");
        let answer = ask_windows(&self.locate, request.into_bytes(), self.limit)
            .map_err(|error| SecretError(error.to_string()))?;
        match answer.status.code() {
            Some(0) => Ok(Some(answer.output)),
            Some(EXIT_NO_ENTRY) => Ok(None),
            Some(EXIT_REFUSED) => Err(SecretError(format!(
                "Windows Credential Manager refused with error {}",
                String::from_utf8_lossy(&answer.output)
            ))),
            _ => Err(SecretError(format!(
                "the Windows program for Credential Manager ended with {}",
                answer.status
            ))),
        }
    }
}

impl SecretStore for WindowsSecretStore {
    fn save(&self, entry: &str, value: &SecretText) -> Result<(), SecretError> {
        let bytes: Vec<u8> = value
            .reveal()
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        self.ask("save", entry, &BASE64.encode(bytes))?
            .map(|_| ())
            .ok_or_else(|| SecretError("Windows Credential Manager did not save it".to_owned()))
    }

    fn read(&self, entry: &str) -> Result<Option<SecretText>, SecretError> {
        let Some(output) = self.ask("read", entry, "")? else {
            return Ok(None);
        };
        let malformed =
            || SecretError("Windows Credential Manager gave an unreadable answer".to_owned());
        let bytes = BASE64.decode(output).ok().ok_or_else(malformed)?;
        let units: Vec<u16> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let value = String::from_utf16(&units).ok().ok_or_else(malformed)?;
        Ok(Some(SecretText::new(value)))
    }

    fn delete(&self, entry: &str) -> Result<(), SecretError> {
        self.ask("delete", entry, "").map(|_| ())
    }
}

#[derive(Default)]
pub struct MemorySecretStore {
    values: Mutex<HashMap<String, SecretText>>,
}

impl MemorySecretStore {
    fn values(&self) -> MutexGuard<'_, HashMap<String, SecretText>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemorySecretStore")
            .field("values", &self.values())
            .finish()
    }
}

impl SecretStore for MemorySecretStore {
    fn save(&self, entry: &str, value: &SecretText) -> Result<(), SecretError> {
        self.values().insert(entry.to_owned(), value.clone());
        Ok(())
    }

    fn read(&self, entry: &str) -> Result<Option<SecretText>, SecretError> {
        Ok(self.values().get(entry).cloned())
    }

    fn delete(&self, entry: &str) -> Result<(), SecretError> {
        self.values().remove(entry);
        Ok(())
    }
}

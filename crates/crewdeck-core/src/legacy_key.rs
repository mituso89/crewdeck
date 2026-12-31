use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{LEGACY_ANTHROPIC_KEY, SecretError, SecretStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegacyKeyState {
    Saved,
    Missing,
    Unavailable,
}

#[derive(Default)]
pub(crate) struct LegacyKey(Mutex<Option<LegacyKeyState>>);

impl LegacyKey {
    pub(crate) fn state(&self, secrets: &dyn SecretStore) -> LegacyKeyState {
        *self
            .known()
            .get_or_insert_with(|| match secrets.read(LEGACY_ANTHROPIC_KEY) {
                Ok(Some(_)) => LegacyKeyState::Saved,
                Ok(None) => LegacyKeyState::Missing,
                Err(_) => LegacyKeyState::Unavailable,
            })
    }

    pub(crate) fn remove(&self, secrets: &dyn SecretStore) -> Result<(), SecretError> {
        let mut known = self.known();
        secrets.delete(LEGACY_ANTHROPIC_KEY)?;
        *known = Some(LegacyKeyState::Missing);
        Ok(())
    }

    fn known(&self) -> MutexGuard<'_, Option<LegacyKeyState>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

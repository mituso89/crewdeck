use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tokio::sync::{oneshot, watch};
use tokio::time::timeout;

use crate::{LEGACY_ANTHROPIC_KEY, SecretError, SecretStore};

const SETTINGS_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegacyKeyState {
    Saved,
    Missing,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Lookup {
    #[default]
    NotAsked,
    Reading,
    Known(LegacyKeyState),
}

#[derive(Default)]
pub(crate) struct LegacyKey(watch::Sender<Lookup>);

impl LegacyKey {
    pub(crate) async fn state(&self, secrets: Arc<dyn SecretStore>) -> LegacyKeyState {
        if advance(&self.0, Lookup::NotAsked, Lookup::Reading) {
            self.start_reading(secrets);
        }
        let mut lookup = self.0.subscribe();
        let known = lookup.wait_for(|lookup| matches!(lookup, Lookup::Known(_)));
        let Ok(Ok(known)) = timeout(SETTINGS_WAIT, known).await else {
            return LegacyKeyState::Unavailable;
        };
        match *known {
            Lookup::Known(state) => state,
            Lookup::NotAsked | Lookup::Reading => LegacyKeyState::Unavailable,
        }
    }

    pub(crate) async fn remove(&self, secrets: Arc<dyn SecretStore>) -> Result<(), SecretError> {
        let lookup = self.0.clone();
        let (answer, answered) = oneshot::channel();
        on_own_thread(move || {
            let removed = secrets.delete(LEGACY_ANTHROPIC_KEY);
            if removed.is_ok() {
                lookup.send_replace(Lookup::Known(LegacyKeyState::Missing));
            }
            let _ = answer.send(removed);
        })?;
        answered
            .await
            .map_err(|error| SecretError(error.to_string()))?
    }

    fn start_reading(&self, secrets: Arc<dyn SecretStore>) {
        let lookup = self.0.clone();
        let started = on_own_thread(move || {
            let state = match secrets.read(LEGACY_ANTHROPIC_KEY) {
                Ok(Some(_)) => LegacyKeyState::Saved,
                Ok(None) => LegacyKeyState::Missing,
                Err(_) => LegacyKeyState::Unavailable,
            };
            advance(&lookup, Lookup::Reading, Lookup::Known(state));
        });
        if started.is_err() {
            advance(&self.0, Lookup::Reading, Lookup::NotAsked);
        }
    }
}

fn advance(lookup: &watch::Sender<Lookup>, from: Lookup, to: Lookup) -> bool {
    lookup.send_if_modified(|now| {
        let moves = *now == from;
        if moves {
            *now = to;
        }
        moves
    })
}

fn on_own_thread(ask: impl FnOnce() + Send + 'static) -> Result<(), SecretError> {
    thread::Builder::new()
        .name("crewdeck-legacy-key".to_owned())
        .spawn(ask)
        .map(drop)
        .map_err(|error| SecretError(error.to_string()))
}

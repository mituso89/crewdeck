use std::sync::{Arc, Mutex, PoisonError};

use crewdeck_store::Store;
use crewdeck_types::{CommandError, Computer, ComputerId};

pub(super) struct SavedComputers {
    _store: Arc<Store>,
    list: Mutex<Vec<Computer>>,
}

impl SavedComputers {
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            _store: store,
            list: Mutex::default(),
        }
    }

    pub async fn list(&self) -> Result<Vec<Computer>, CommandError> {
        Ok(self
            .list
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    pub async fn add(&self, address: &str) -> Result<Computer, CommandError> {
        let computer = Computer {
            id: ComputerId::new(),
            name: address.to_owned(),
            address: address.to_owned(),
        };
        self.list
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(computer.clone());
        Ok(computer)
    }

    pub async fn remove(&self, id: ComputerId) -> Result<(), CommandError> {
        self.list
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|computer| computer.id != id);
        Ok(())
    }
}

use std::sync::Arc;

use crewdeck_store::{Reader, Store};
use crewdeck_types::{CommandError, Computer, ComputerId};

use crate::{command_error, read};

pub(super) struct SavedComputers(Arc<Store>);

impl SavedComputers {
    pub fn new(store: Arc<Store>) -> Self {
        Self(store)
    }

    pub async fn list(&self) -> Result<Vec<Computer>, CommandError> {
        read(&self.0, Reader::computers).await
    }

    pub async fn add(&self, address: &str) -> Result<Computer, CommandError> {
        self.0
            .writer()
            .add_computer(address.to_owned(), address.to_owned())
            .await
            .map_err(|error| command_error(&error))
    }

    pub async fn remove(&self, id: ComputerId) -> Result<(), CommandError> {
        self.0
            .writer()
            .remove_computer(id)
            .await
            .map_err(|error| command_error(&error))
    }
}

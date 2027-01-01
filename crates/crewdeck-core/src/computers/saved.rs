use std::collections::HashMap;
use std::sync::Arc;

use crewdeck_store::{Reader, Store};
use crewdeck_types::{CommandError, Computer, ComputerId};

use super::place::Seen;
use crate::{command_error, read};

pub(super) struct SavedComputers(Arc<Store>);

impl SavedComputers {
    pub fn new(store: Arc<Store>) -> Self {
        Self(store)
    }

    pub async fn list(&self) -> Result<Vec<Computer>, CommandError> {
        read(&self.0, Reader::computers).await
    }

    pub async fn last_views(&self) -> Result<HashMap<ComputerId, Seen>, CommandError> {
        let views = read(&self.0, Reader::last_views).await?;
        Ok(views
            .into_iter()
            .map(|(id, view, at_ms)| {
                let view = Arc::new(view);
                (id, Seen { view, at_ms })
            })
            .collect())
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

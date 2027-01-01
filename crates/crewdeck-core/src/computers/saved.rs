use std::collections::HashMap;
use std::sync::Arc;

use crewdeck_store::{KeptCopy, Reader, Store};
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
            .map(|saved| {
                let seen = Seen {
                    view: Arc::new(saved.view),
                    noticed: saved.noticed,
                    at_ms: saved.at_ms,
                };
                (saved.computer_id, seen)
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

    pub async fn copies(&self) -> Result<HashMap<ComputerId, KeptCopy>, CommandError> {
        let copies = read(&self.0, Reader::kept_copies).await?;
        Ok(copies
            .into_iter()
            .map(|copy| (copy.computer_id, copy))
            .collect())
    }

    pub async fn set_copy(&self, id: ComputerId, on: bool) -> Result<(), CommandError> {
        let writer = self.0.writer();
        if on {
            writer.keep_copy_of(id).await
        } else {
            writer.drop_copy_of(id).await
        }
        .map_err(|error| command_error(&error))
    }

    pub async fn take_over(
        &self,
        id: ComputerId,
        number: i64,
        name: String,
    ) -> Result<Computer, CommandError> {
        self.0
            .writer()
            .record_take_over(id, number, name)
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

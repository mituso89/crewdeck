use std::sync::Arc;

use crewdeck_forge::{Error, Tickets, azure_project_address};
use crewdeck_mcp::{TicketReader, TicketReading};
use crewdeck_store::Store;
use crewdeck_types::{CommandError, Keys, ProjectId, SetTicketSettings, TaskId, TicketSettings};

use crate::{command_error, read};

pub(crate) struct CrewTickets(pub(crate) Tickets);

impl TicketReader for CrewTickets {
    fn read_ticket(&self, task_id: TaskId, ticket: Option<u64>) -> TicketReading<'_> {
        Box::pin(async move {
            self.0
                .read_of_task(task_id, ticket)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

pub async fn set_ticket_settings(
    store: &Arc<Store>,
    keys: Keys,
    input: SetTicketSettings,
) -> Result<TicketSettings, CommandError> {
    let (organization, azure_project) =
        azure_project_address(&input.address).map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    let project_id = input.project_id;
    let saved = read(store, move |reader| {
        reader.project_ticket_settings(project_id)
    })
    .await?;
    let is_same_place = saved.is_some_and(|saved| {
        saved.organization == organization && saved.azure_project == azure_project
    });
    if input.send_comments || !is_same_place {
        Tickets::new(Arc::clone(store), keys)
            .check_project(&organization, &azure_project)
            .await
            .map_err(|error| not_reached(&error, &organization, &azure_project))?;
    }
    store
        .writer()
        .set_ticket_settings(TicketSettings {
            project_id,
            organization,
            azure_project,
            send_comments: input.send_comments,
        })
        .await
        .map_err(|error| command_error(&error))
}

fn not_reached(error: &Error, organization: &str, azure_project: &str) -> CommandError {
    let message = match error {
        Error::NotConnected { .. } => {
            format!("add {organization} with its access token in Settings > Code hosts first")
        }
        Error::NotFoundOnHost { .. } => {
            format!("{organization} has no project `{azure_project}` that the saved token can see")
        }
        error => format!(
            "{error}. For tickets the access token also needs the scope Work Items: Read & write"
        ),
    };
    CommandError { message }
}

pub async fn remove_ticket_settings(
    store: &Arc<Store>,
    project_id: ProjectId,
) -> Result<(), CommandError> {
    store
        .writer()
        .remove_ticket_settings(project_id)
        .await
        .map_err(|error| command_error(&error))
}

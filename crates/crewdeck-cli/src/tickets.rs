use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Subcommand;
use crewdeck_types::{CoreCommand, SetTicketSettings, TicketSettings};

use crate::{
    OTHER_ANSWER, change_settings, clean_line, read_database, registered_project,
    require_running_core,
};

const ANSWER_WAIT: Duration = Duration::from_secs(120);

#[derive(Subcommand)]
pub(crate) enum TicketsCommand {
    Show {
        #[arg(long)]
        json: bool,
    },
    Set {
        address: String,
        #[arg(long)]
        comments: bool,
    },
    Remove,
}

pub(crate) async fn run(
    data_dir: &Path,
    project: Option<PathBuf>,
    command: TicketsCommand,
) -> Result<(), String> {
    match command {
        TicketsCommand::Show { json } => {
            let project_id = registered_project(data_dir, project).await?.id;
            let found = read_database(data_dir, move |reader| {
                reader.project_ticket_settings(project_id)
            })
            .await?
            .flatten();
            if json {
                let text = serde_json::to_string_pretty(&found);
                println!("{}", text.map_err(|error| error.to_string())?);
                return Ok(());
            }
            println!(
                "{}",
                found.map_or_else(|| "No tickets.".to_owned(), |found| shown(&found))
            );
        }
        TicketsCommand::Set { address, comments } => {
            let control = require_running_core(data_dir).await?;
            let project_id = registered_project(data_dir, project).await?.id;
            let set = CoreCommand::SetTicketSettings(SetTicketSettings {
                project_id,
                address,
                send_comments: comments,
            });
            let settings = change_settings(&control, set, ANSWER_WAIT).await?;
            let saved = settings
                .ticket_settings
                .iter()
                .find(|saved| saved.project_id == project_id)
                .ok_or(OTHER_ANSWER)?;
            println!("{}", shown(saved));
        }
        TicketsCommand::Remove => {
            let control = require_running_core(data_dir).await?;
            let project_id = registered_project(data_dir, project).await?.id;
            let remove = CoreCommand::RemoveTicketSettings { project_id };
            change_settings(&control, remove, ANSWER_WAIT).await?;
            println!("tasks of this project no longer use tickets");
        }
    }
    Ok(())
}

fn shown(settings: &TicketSettings) -> String {
    format!(
        "tickets of {} in {}; comments on a task's own ticket {}",
        clean_line(&settings.azure_project),
        clean_line(&settings.organization),
        if settings.send_comments {
            "go by themselves"
        } else {
            "ask with a card"
        }
    )
}

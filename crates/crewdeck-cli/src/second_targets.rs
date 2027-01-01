use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Subcommand;
use crewdeck_types::{CoreCommand, SecondTarget};

use crate::{
    OTHER_ANSWER, change_settings, clean_line, read_database, registered_project,
    require_running_core,
};

const ANSWER_WAIT: Duration = Duration::from_secs(60);

#[derive(Subcommand)]
pub(crate) enum SecondTargetCommand {
    Show {
        #[arg(long)]
        json: bool,
    },
    Set {
        branch: String,
        #[arg(long)]
        draft: bool,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        assignee: Option<String>,
    },
    Remove,
}

pub(crate) async fn run(
    data_dir: &Path,
    project: Option<PathBuf>,
    command: SecondTargetCommand,
) -> Result<(), String> {
    match command {
        SecondTargetCommand::Show { json } => {
            let project_id = registered_project(data_dir, project).await?.id;
            let found = read_database(data_dir, move |reader| reader.second_target(project_id))
                .await?
                .flatten();
            if json {
                let text = serde_json::to_string_pretty(&found);
                println!("{}", text.map_err(|error| error.to_string())?);
                return Ok(());
            }
            println!(
                "{}",
                found.map_or_else(|| "No second target.".to_owned(), |found| shown(&found))
            );
        }
        SecondTargetCommand::Set {
            branch,
            draft,
            label,
            assignee,
        } => {
            let control = require_running_core(data_dir).await?;
            let project_id = registered_project(data_dir, project).await?.id;
            let set = CoreCommand::SetSecondTarget(SecondTarget {
                project_id,
                branch,
                first_draft: draft,
                first_label: label,
                first_assignee: assignee,
            });
            let settings = change_settings(&control, set, ANSWER_WAIT).await?;
            let saved = settings
                .second_targets
                .iter()
                .find(|target| target.project_id == project_id)
                .ok_or(OTHER_ANSWER)?;
            println!("{}", shown(saved));
        }
        SecondTargetCommand::Remove => {
            let control = require_running_core(data_dir).await?;
            let project_id = registered_project(data_dir, project).await?.id;
            let remove = CoreCommand::RemoveSecondTarget { project_id };
            change_settings(&control, remove, ANSWER_WAIT).await?;
            println!("tasks of this project now open one pull request");
        }
    }
    Ok(())
}

fn shown(target: &SecondTarget) -> String {
    let mut first = vec![
        if target.first_draft {
            "a draft"
        } else {
            "ready"
        }
        .to_owned(),
    ];
    if let Some(label) = &target.first_label {
        first.push(format!("label {}", clean_line(label)));
    }
    if let Some(assignee) = &target.first_assignee {
        first.push(format!("assignee {}", clean_line(assignee)));
    }
    format!(
        "also opens a pull request to {}; the first one is {}",
        clean_line(&target.branch),
        first.join(", ")
    )
}

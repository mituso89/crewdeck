use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use clap::Subcommand;
use crewdeck_types::SecondTarget;
use serde::{Deserialize, Serialize};

use crate::checks::read_of_project;
use crate::{
    ApiError, ControlState, absolute_project_path, ask, clean_line, control_auth,
    unless_client_leaves,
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

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetRequest {
    project_path: String,
    branch: String,
    first_draft: bool,
    first_label: Option<String>,
    first_assignee: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoveRequest {
    project_path: String,
}

pub(crate) async fn set_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<SetRequest>,
) -> Result<Json<SecondTarget>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        let path = Path::new(&input.project_path);
        let project = crewdeck_core::registered_project_at_path(&state.store, path).await?;
        let input = SecondTarget {
            project_id: project.id,
            branch: input.branch,
            first_draft: input.first_draft,
            first_label: input.first_label,
            first_assignee: input.first_assignee,
        };
        crewdeck_core::set_second_target(&state.store, &state.data_dir, input).await
    })
    .await
}

pub(crate) async fn remove_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<RemoveRequest>,
) -> Result<Json<()>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        let path = Path::new(&input.project_path);
        let project = crewdeck_core::registered_project_at_path(&state.store, path).await?;
        crewdeck_core::remove_second_target(&state.store, project.id).await
    })
    .await
}

pub(crate) async fn run(
    data_dir: &Path,
    project: Option<PathBuf>,
    command: SecondTargetCommand,
) -> Result<(), String> {
    match command {
        SecondTargetCommand::Show { json } => {
            let found = read_of_project(data_dir, project, |reader, project| {
                reader.second_target(project.id)
            })
            .await?;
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
            let request = SetRequest {
                project_path: absolute_project_path(project)?,
                branch,
                first_draft: draft,
                first_label: label,
                first_assignee: assignee,
            };
            let saved = ask(data_dir, "/second-target/set", &request, ANSWER_WAIT).await?;
            println!("{}", shown(&saved));
        }
        SecondTargetCommand::Remove => {
            let request = RemoveRequest {
                project_path: absolute_project_path(project)?,
            };
            ask::<()>(data_dir, "/second-target/remove", &request, ANSWER_WAIT).await?;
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

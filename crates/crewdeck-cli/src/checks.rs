use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use crewdeck_store::Reader;
use crewdeck_types::{AddProjectCheck, CheckId, Project, ProjectCheck, SetCheckMinutes};
use serde::{Deserialize, Serialize};

use crate::{
    ApiError, ControlState, absolute_project_path, ask, clean_line, control_auth,
    unless_client_leaves,
};

const ANSWER_WAIT: Duration = Duration::from_secs(60);
const CLEAN_WAIT: Duration = Duration::from_secs(600);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AddRequest {
    project_path: String,
    command: String,
    minutes: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeleteRequest {
    check_id: CheckId,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CleanRequest {
    project_path: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cleaned {
    project: Project,
    removed: bool,
}

pub(crate) async fn add_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<AddRequest>,
) -> Result<Json<ProjectCheck>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        let path = Path::new(&input.project_path);
        let project = crewdeck_core::registered_project_at_path(&state.store, path).await?;
        let input = AddProjectCheck {
            project_id: project.id,
            command: input.command,
            minutes: input.minutes,
        };
        crewdeck_core::add_project_check(&state.store, input).await
    })
    .await
}

pub(crate) async fn time_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<SetCheckMinutes>,
) -> Result<Json<ProjectCheck>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { crewdeck_core::set_check_minutes(&state.store, input).await })
        .await
}

pub(crate) async fn delete_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<DeleteRequest>,
) -> Result<Json<ProjectCheck>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        crewdeck_core::delete_project_check(&state.store, input.check_id).await
    })
    .await
}

pub(crate) async fn clean_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<CleanRequest>,
) -> Result<Json<Cleaned>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        let path = Path::new(&input.project_path);
        let project = crewdeck_core::registered_project_at_path(&state.store, path).await?;
        let removed =
            crewdeck_core::clean_check_folder(&state.store, &state.data_dir, project.id).await?;
        Ok(Cleaned { project, removed })
    })
    .await
}

pub(crate) async fn add(
    data_dir: &Path,
    project: Option<PathBuf>,
    command: String,
    minutes: u32,
) -> Result<(), String> {
    let request = AddRequest {
        project_path: absolute_project_path(project)?,
        command,
        minutes,
    };
    let check: ProjectCheck = ask(data_dir, "/checks/add", &request, ANSWER_WAIT).await?;
    println!("added {}", check_text(&check));
    Ok(())
}

pub(crate) async fn time(data_dir: &Path, check_id: &str, minutes: u32) -> Result<(), String> {
    let request = SetCheckMinutes {
        check_id: parse_id(check_id)?,
        minutes,
    };
    let check: ProjectCheck = ask(data_dir, "/checks/time", &request, ANSWER_WAIT).await?;
    println!("changed {}", check_text(&check));
    Ok(())
}

pub(crate) async fn delete(data_dir: &Path, check_id: &str) -> Result<(), String> {
    let request = DeleteRequest {
        check_id: parse_id(check_id)?,
    };
    let check: ProjectCheck = ask(data_dir, "/checks/delete", &request, ANSWER_WAIT).await?;
    println!("deleted {}", check_text(&check));
    Ok(())
}

pub(crate) async fn clean(data_dir: &Path, project: Option<PathBuf>) -> Result<(), String> {
    let request = CleanRequest {
        project_path: absolute_project_path(project)?,
    };
    let cleaned: Cleaned = ask(data_dir, "/checks/clean", &request, CLEAN_WAIT).await?;
    let name = clean_line(&cleaned.project.name);
    if cleaned.removed {
        println!("removed the check folder of project {name}; the next check makes a new one");
    } else {
        println!("project {name} has no check folder");
    }
    Ok(())
}

pub(crate) async fn list(
    data_dir: &Path,
    project: Option<PathBuf>,
    json: bool,
) -> Result<(), String> {
    let checks = read_of_project(data_dir, project, |reader, project| {
        let mut checks = reader.project_checks()?;
        checks.retain(|check| check.project_id == project.id);
        Ok(checks)
    })
    .await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&checks).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if checks.is_empty() {
        println!("No required checks.");
    }
    for check in &checks {
        println!("{}", check_text(check));
    }
    Ok(())
}

pub(crate) async fn read_of_project<T: Send + 'static>(
    data_dir: &Path,
    project: Option<PathBuf>,
    query: impl FnOnce(&Reader, &Project) -> crewdeck_store::Result<T> + Send + 'static,
) -> Result<T, String> {
    let root = crewdeck_git::repo_root(Path::new(&absolute_project_path(project)?))
        .await
        .map_err(|error| error.to_string())?
        .to_string_lossy()
        .into_owned();
    let database = data_dir.join(crewdeck_core::DB_FILE);
    tokio::task::spawn_blocking(move || {
        let missing = || format!("no project is registered for {root}");
        if !database.exists() {
            return Err(missing());
        }
        let reader = Reader::open(&database).map_err(|error| error.to_string())?;
        let projects = reader.projects().map_err(|error| error.to_string())?;
        let project = projects
            .iter()
            .find(|project| project.repo_path == root)
            .ok_or_else(missing)?;
        query(&reader, project).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

fn parse_id(id: &str) -> Result<CheckId, String> {
    id.parse()
        .map_err(|error| format!("check id {id} is not a valid id: {error}"))
}

fn check_text(check: &ProjectCheck) -> String {
    format!(
        "{}  {}  up to {} min",
        check.id,
        clean_line(&check.command),
        check.minutes
    )
}

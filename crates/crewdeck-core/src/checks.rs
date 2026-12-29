use std::path::Path;
use std::sync::Arc;

use crewdeck_git::Git;
use crewdeck_store::{Reader, Store};
use crewdeck_types::{
    AddProjectCheck, CheckCommand, CheckId, CommandError, Project, ProjectCheck, ProjectId,
    SetCheckMinutes,
};

use crate::{command_error, read, worktrees_dir};

fn refused(error: impl std::fmt::Display) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

pub async fn add_project_check(
    store: &Arc<Store>,
    input: AddProjectCheck,
) -> Result<ProjectCheck, CommandError> {
    let command: CheckCommand = input.command.parse().map_err(refused)?;
    store
        .writer()
        .add_project_check(input.project_id, command, input.minutes)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn set_check_minutes(
    store: &Arc<Store>,
    input: SetCheckMinutes,
) -> Result<ProjectCheck, CommandError> {
    store
        .writer()
        .set_check_minutes(input.check_id, input.minutes)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn delete_project_check(
    store: &Arc<Store>,
    check_id: CheckId,
) -> Result<ProjectCheck, CommandError> {
    store
        .writer()
        .delete_project_check(check_id)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn clean_check_folder(
    store: &Arc<Store>,
    data_dir: &Path,
    project_id: ProjectId,
) -> Result<bool, CommandError> {
    let project = project_to_clean(store, project_id).await?;
    remove_check_folder(&project, data_dir).await
}

async fn project_to_clean(
    store: &Arc<Store>,
    project_id: ProjectId,
) -> Result<Project, CommandError> {
    read(store, move |reader: &Reader| reader.project(project_id))
        .await?
        .ok_or_else(|| refused(format!("project {project_id} was not found")))
}

async fn remove_check_folder(project: &Project, data_dir: &Path) -> Result<bool, CommandError> {
    Git::new(&project.repo_path, worktrees_dir(data_dir))
        .remove_check_folder(project.id)
        .await
        .map_err(refused)
}

pub async fn remove_project(
    store: &Arc<Store>,
    data_dir: &Path,
    project_id: ProjectId,
) -> Result<(), CommandError> {
    let project = project_to_clean(store, project_id).await?;
    store
        .writer()
        .remove_project(project_id)
        .await
        .map_err(|error| command_error(&error))?;
    if let Err(error) = remove_check_folder(&project, data_dir).await {
        eprintln!(
            "crewdeck: the check folder of a removed project was left behind: {}",
            error.message
        );
    }
    Ok(())
}

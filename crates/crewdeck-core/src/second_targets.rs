use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_git::{Error as GitError, Git};
use crewdeck_store::Store;
use crewdeck_types::{CommandError, ProjectId, SecondTarget};

use crate::{command_error, read, worktrees_dir};

const LOOK_TIMEOUT: Duration = Duration::from_secs(20);

pub async fn set_second_target(
    store: &Arc<Store>,
    data_dir: &Path,
    input: SecondTarget,
) -> Result<SecondTarget, CommandError> {
    let project_id = input.project_id;
    let project = read(store, move |reader| reader.project(project_id))
        .await?
        .ok_or_else(|| CommandError {
            message: format!("project {project_id} was not found"),
        })?;
    let branch = input.branch.trim();
    if !branch.is_empty() {
        let git = Git::new(&project.repo_path, worktrees_dir(data_dir));
        let found = tokio::time::timeout(LOOK_TIMEOUT, git.target_on_origin(branch)).await;
        if let Ok(Err(GitError::BaseNotOnOrigin { .. })) = found {
            return Err(CommandError {
                message: format!(
                    "`{branch}` is not a branch on origin. Push it first, or check its name."
                ),
            });
        }
    }
    store
        .writer()
        .set_second_target(input)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn remove_second_target(
    store: &Arc<Store>,
    project_id: ProjectId,
) -> Result<(), CommandError> {
    store
        .writer()
        .remove_second_target(project_id)
        .await
        .map_err(|error| command_error(&error))
}

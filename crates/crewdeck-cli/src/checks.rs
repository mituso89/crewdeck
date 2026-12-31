use std::path::{Path, PathBuf};
use std::time::Duration;

use crewdeck_types::{
    AddProjectCheck, CheckId, CoreAnswer, CoreCommand, ProjectCheck, SetCheckMinutes,
};

use crate::{
    OTHER_ANSWER, change_settings, clean_line, read_database, registered_project,
    require_running_core, send,
};

const ANSWER_WAIT: Duration = Duration::from_secs(60);
const CLEAN_WAIT: Duration = Duration::from_secs(600);

pub(crate) async fn add(
    data_dir: &Path,
    project: Option<PathBuf>,
    command: String,
    minutes: u32,
) -> Result<(), String> {
    let control = require_running_core(data_dir).await?;
    let project_id = registered_project(data_dir, project).await?.id;
    let add = CoreCommand::AddProjectCheck(AddProjectCheck {
        project_id,
        command,
        minutes,
    });
    let settings = change_settings(&control, add, ANSWER_WAIT).await?;
    let check = settings
        .project_checks
        .iter()
        .filter(|check| check.project_id == project_id)
        .max_by_key(|check| check.id)
        .ok_or(OTHER_ANSWER)?;
    println!("added {}", check_text(check));
    Ok(())
}

pub(crate) async fn time(data_dir: &Path, check_id: &str, minutes: u32) -> Result<(), String> {
    let check_id = parse_id(check_id)?;
    let control = require_running_core(data_dir).await?;
    let change = CoreCommand::SetCheckMinutes(SetCheckMinutes { check_id, minutes });
    let settings = change_settings(&control, change, ANSWER_WAIT).await?;
    let check = find(&settings.project_checks, check_id).ok_or(OTHER_ANSWER)?;
    println!("changed {}", check_text(check));
    Ok(())
}

pub(crate) async fn delete(data_dir: &Path, check_id: &str) -> Result<(), String> {
    let check_id = parse_id(check_id)?;
    let control = require_running_core(data_dir).await?;
    let known = read_database(data_dir, |reader| reader.project_checks())
        .await?
        .unwrap_or_default();
    let delete = CoreCommand::DeleteProjectCheck { check_id };
    change_settings(&control, delete, ANSWER_WAIT).await?;
    let deleted = find(&known, check_id).map_or_else(|| check_id.to_string(), check_text);
    println!("deleted {deleted}");
    Ok(())
}

pub(crate) async fn clean(data_dir: &Path, project: Option<PathBuf>) -> Result<(), String> {
    let control = require_running_core(data_dir).await?;
    let project = registered_project(data_dir, project).await?;
    let clean = CoreCommand::CleanCheckFolder {
        project_id: project.id,
    };
    let CoreAnswer::CheckFolderRemoved(removed) = send(&control, clean, CLEAN_WAIT).await? else {
        return Err(OTHER_ANSWER.to_owned());
    };
    let name = clean_line(&project.name);
    if removed {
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
    let project_id = registered_project(data_dir, project).await?.id;
    let mut checks = read_database(data_dir, |reader| reader.project_checks())
        .await?
        .unwrap_or_default();
    checks.retain(|check| check.project_id == project_id);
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

fn find(checks: &[ProjectCheck], id: CheckId) -> Option<&ProjectCheck> {
    checks.iter().find(|check| check.id == id)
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

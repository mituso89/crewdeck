use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use crewdeck_types::{
    CommandError, MovePreview, MoveResult, MoveTask, MoveView, MovedAnswer, MovedFile, MovedTasks,
    RepoVisibility, TaskId, TaskStartedAgain, attachment_size,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{
    ApiError, ControlState, checked_response, clean_line, clean_text, control_auth,
    late_request_error, require_running_core,
};

const WORK_CHANGED: &str = "The work changed after you looked at it. Nothing was sent, and the crewmate is now stopped.\nTo keep the task here instead, ask the assistant to go on with it.";
const MOVE_ANSWER_WAIT: Duration = Duration::from_secs(15 * 60);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskRequest {
    id: TaskId,
}

async fn unless_client_leaves<T: Send + 'static>(
    work: impl Future<Output = Result<T, CommandError>> + Send + 'static,
) -> Result<Json<T>, ApiError> {
    let failed = |status, message: String| ApiError(status, CommandError { message });
    match tokio::spawn(work).await {
        Ok(Ok(done)) => Ok(Json(done)),
        Ok(Err(error)) => Err(ApiError(StatusCode::BAD_REQUEST, error)),
        Err(error) => Err(failed(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())),
    }
}

pub(crate) async fn preview_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<TaskRequest>,
) -> Result<Json<MoveView>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { state.mover.preview(input.id).await }).await
}

pub(crate) async fn move_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<MoveTask>,
) -> Result<Json<MoveResult>, ApiError> {
    control_auth(&headers, &state.token)?;
    let crew = state.crew.borrow().clone();
    unless_client_leaves(async move {
        let (result, _) = state.mover.move_task(crew, &input).await?;
        Ok(result)
    })
    .await
}

pub(crate) async fn moved_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
) -> Result<Json<MovedTasks>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { state.mover.moved_tasks().await }).await
}

pub(crate) async fn open_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<TaskRequest>,
) -> Result<Json<TaskStartedAgain>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        let (opened, _) = state.mover.open_by_id(input.id).await?;
        Ok(opened)
    })
    .await
}

async fn ask<T: DeserializeOwned>(
    data_dir: &Path,
    path: &str,
    input: &impl Serialize,
) -> Result<T, String> {
    let control = require_running_core(data_dir).await?;
    let late = |error: reqwest::Error| late_request_error(&error, MOVE_ANSWER_WAIT);
    let response = reqwest::Client::builder()
        .timeout(MOVE_ANSWER_WAIT)
        .build()
        .map_err(|error| error.to_string())?
        .post(format!("{}{path}", control.url))
        .bearer_auth(&control.token)
        .json(input)
        .send()
        .await
        .map_err(late)?;
    checked_response(response).await?.json().await.map_err(late)
}

fn parse_id(id: &str) -> Result<TaskId, String> {
    id.parse()
        .map_err(|error| format!("task id {id} is not a valid id: {error}"))
}

pub(crate) async fn move_task(
    data_dir: &Path,
    task_id: &str,
    confirm: Option<String>,
) -> Result<(), String> {
    let task_id = parse_id(task_id)?;
    let version = match confirm {
        Some(version) => Some(version),
        None => match ask(data_dir, "/move/preview", &TaskRequest { id: task_id }).await? {
            MoveView::Ready { preview } => {
                print!("{}", preview_text(task_id, &preview));
                return Ok(());
            }
            MoveView::Sent { .. } => None,
        },
    };
    let task = match ask(data_dir, "/move", &MoveTask { task_id, version }).await? {
        MoveResult::Moved { task } => task,
        MoveResult::Changed { preview } => {
            println!("{WORK_CHANGED}\n");
            print!("{}", preview_text(task_id, &preview));
            return Err(
                "nothing was sent, because the work changed after the last look at it; read the updated preview and run the command at its end"
                    .to_owned(),
            );
        }
    };
    println!(
        "moved task {} ({}); on the other computer, run crewdeck-cli moved",
        task.id,
        clean_line(&task.title)
    );
    Ok(())
}

pub(crate) async fn moved(data_dir: &Path, json: bool) -> Result<(), String> {
    let moved: MovedTasks = ask(data_dir, "/moved", &()).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&moved).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    print!("{}", moved_text(&moved));
    Ok(())
}

pub(crate) async fn open_moved(data_dir: &Path, id: &str) -> Result<(), String> {
    let id = parse_id(id)?;
    let opened: TaskStartedAgain = ask(data_dir, "/moved/open", &TaskRequest { id }).await?;
    println!(
        "{} task {} ({})",
        if opened.created {
            "opened"
        } else {
            "already opened here as"
        },
        opened.task.id,
        clean_line(&opened.task.title)
    );
    Ok(())
}

fn moved_text(moved: &MovedTasks) -> String {
    let mut text = String::new();
    if moved.tasks.is_empty() {
        text.push_str("No moved tasks are waiting.\n");
    }
    for task in &moved.tasks {
        let _ = writeln!(
            text,
            "{}  {}  {}  {}",
            task.id,
            clean_line(&task.repo),
            clean_line(&task.key),
            clean_line(&task.title)
        );
    }
    for problem in &moved.problems {
        let _ = writeln!(
            text,
            "project {}: {}",
            problem.project_id,
            clean_line(&problem.message)
        );
    }
    text
}

fn preview_text(task_id: TaskId, preview: &MovePreview) -> String {
    let mut text = String::new();
    let warning = match preview.visibility {
        RepoVisibility::Public => "PUBLIC: everyone on the internet can read what is sent",
        RepoVisibility::Private => "private: people with access to the repository can read it",
        RepoVisibility::Internal => "internal: everyone in the organization can read it",
        RepoVisibility::Unknown => {
            "crewdeck could not find out whether it is public; if it is, everyone can read what is sent"
        }
    };
    let _ = writeln!(
        text,
        "Nothing was sent yet. Moving this task sends to GitHub:\n"
    );
    let _ = writeln!(
        text,
        "Repository: {} ({warning})",
        clean_line(&preview.repo)
    );
    let _ = writeln!(text, "Ref: {}", clean_line(&preview.reference));
    let _ = writeln!(text, "Title: {}", clean_line(&preview.title));
    section(&mut text, "Brief", &preview.brief);
    if let Some(report) = &preview.report {
        section(&mut text, "Last report", report);
    }
    list(
        &mut text,
        "Your answers",
        preview.answers.iter().map(answer_text),
    );
    if !preview.commits.is_empty() {
        text.push_str("\nCommits:\n");
        for message in &preview.commits {
            let message = clean_text(message).replace('\n', "\n  ");
            let _ = writeln!(text, "- {message}");
        }
    }
    list(&mut text, "Changed files", preview.files.iter().cloned());
    list(
        &mut text,
        "Files only in earlier commits, which are sent too",
        preview.earlier_files.iter().cloned(),
    );
    if preview.unfinished {
        text.push_str("\nEdits that are not committed are sent too, as one extra commit.\n");
    }
    list(
        &mut text,
        "Attached files",
        preview.attachments.iter().map(file_text),
    );
    list(
        &mut text,
        "Attached files left out",
        preview
            .left_out
            .iter()
            .map(|file| format!("{}: {}", file.name, file.reason)),
    );
    text.push_str("\nNot moved: the agent's conversation, remembered commands, directions, keys, and files that git ignores, such as .env.\n");
    if preview.ignored_files {
        text.push_str("The task folder holds files that git ignores. They are deleted with the folder when the task moves.\n");
    }
    let _ = writeln!(
        text,
        "\nThe crewmate here is stopped and the task is closed on this computer. To move it, run:\ncrewdeck-cli move {task_id} --confirm {}",
        clean_line(&preview.version)
    );
    text
}

fn section(text: &mut String, name: &str, body: &str) {
    let _ = writeln!(text, "\n{name}:");
    for line in clean_text(body).lines() {
        let _ = writeln!(text, "  {line}");
    }
}

fn list(text: &mut String, name: &str, items: impl Iterator<Item = String>) {
    let mut items = items.peekable();
    if items.peek().is_none() {
        return;
    }
    let _ = writeln!(text, "\n{name}:");
    for item in items {
        let _ = writeln!(text, "- {}", clean_line(&item));
    }
}

fn answer_text(answer: &MovedAnswer) -> String {
    let note = answer
        .note
        .as_ref()
        .map_or_else(String::new, |note| format!(" (note: {note})"));
    format!("{}: {}{note}", answer.question, answer.answer)
}

fn file_text(file: &MovedFile) -> String {
    format!(
        "{} ({})",
        file.name,
        attachment_size(usize::try_from(file.size_bytes).unwrap_or_default())
    )
}

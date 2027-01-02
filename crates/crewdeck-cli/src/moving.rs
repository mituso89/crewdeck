use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use crewdeck_types::{
    CoreAnswer, CoreCommand, MovePreview, MoveResult, MoveTask, MoveView, MovedAnswer, MovedFile,
    MovedTasks, OpenMovedTask, ProjectId, RepoVisibility, TaskId, ThroughGithub, attachment_size,
};

use crate::{
    Control, OTHER_ANSWER, ask, clean_line, clean_text, read_database, require_running_core, send,
};

const WORK_CHANGED: &str = "The work changed after you looked at it. Nothing was sent, and the crewmate is now stopped.\nTo keep the task here instead, ask the assistant to go on with it.";
const MOVE_ANSWER_WAIT: Duration = Duration::from_secs(15 * 60);

fn parse_id(id: &str) -> Result<TaskId, String> {
    id.parse()
        .map_err(|error| format!("task id {id} is not a valid id: {error}"))
}

async fn look_at(data_dir: &Path, task_id: TaskId) -> Result<MoveView, String> {
    match ask(
        data_dir,
        CoreCommand::MovePreview { task_id },
        MOVE_ANSWER_WAIT,
    )
    .await?
    {
        CoreAnswer::MoveView(view) => Ok(view),
        _ => Err(OTHER_ANSWER.to_owned()),
    }
}

async fn waiting_tasks(control: &Control) -> Result<MovedTasks, String> {
    match send(control, CoreCommand::MovedTasks, MOVE_ANSWER_WAIT).await? {
        CoreAnswer::MovedTasks(moved) => Ok(moved),
        _ => Err(OTHER_ANSWER.to_owned()),
    }
}

async fn project_of_moved(
    data_dir: &Path,
    control: &Control,
    id: TaskId,
) -> Result<ProjectId, String> {
    let MovedTasks { tasks, problems } = waiting_tasks(control).await?;
    if let Some(task) = tasks.iter().find(|task| task.id == id) {
        return Ok(task.project_id);
    }
    let opened = read_database(data_dir, move |reader| reader.tasks_moved_from(id))
        .await?
        .unwrap_or_default();
    opened.last().map(|task| task.project_id).ok_or_else(|| {
        let mut message = format!("no moved task {id} is waiting for this computer");
        for problem in problems {
            message.push_str("; ");
            message.push_str(&problem.message);
        }
        message
    })
}

pub(crate) async fn move_task(
    data_dir: &Path,
    task_id: &str,
    confirm: Option<String>,
) -> Result<(), String> {
    let task_id = parse_id(task_id)?;
    let version = match confirm {
        Some(version) => Some(version),
        None => match look_at(data_dir, task_id).await? {
            MoveView::Ready { preview } => {
                print!("{}", preview_text(task_id, &preview));
                return Ok(());
            }
            MoveView::Sent { .. } => None,
        },
    };
    let command = CoreCommand::MoveTask(MoveTask { task_id, version });
    let CoreAnswer::MoveResult(result) = ask(data_dir, command, MOVE_ANSWER_WAIT).await? else {
        return Err(OTHER_ANSWER.to_owned());
    };
    let task = match result {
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
    let control = require_running_core(data_dir).await?;
    let moved = waiting_tasks(&control).await?;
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
    let control = require_running_core(data_dir).await?;
    let project_id = project_of_moved(data_dir, &control, id).await?;
    let open = CoreCommand::OpenMovedTask(OpenMovedTask { project_id, id });
    let CoreAnswer::TaskStarted(opened) = send(&control, open, MOVE_ANSWER_WAIT).await? else {
        return Err(OTHER_ANSWER.to_owned());
    };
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

fn destination_text(github: &ThroughGithub) -> String {
    let warning = match github.visibility {
        RepoVisibility::Public => "PUBLIC: everyone on the internet can read what is sent",
        RepoVisibility::Private => "private: people with access to the repository can read it",
        RepoVisibility::Internal => "internal: everyone in the organization can read it",
        RepoVisibility::Unknown => {
            "crewdeck could not find out whether it is public; if it is, everyone can read what is sent"
        }
    };
    format!(
        "Repository: {} ({warning})\nRef: {}\n",
        clean_line(&github.repo),
        clean_line(&github.reference)
    )
}

fn preview_text(task_id: TaskId, preview: &MovePreview) -> String {
    let mut text = "Nothing was sent yet. Moving this task sends to GitHub:\n\n".to_owned();
    if let Some(github) = &preview.github {
        text.push_str(&destination_text(github));
    }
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

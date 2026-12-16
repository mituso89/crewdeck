use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_store::{Error as StoreError, Reader, Store, Writer};
use crewdeck_types::{
    AnswerCard, Card, CardShape, CommandError, DecisionOption, Snapshot, StoreChanged, SubmitText,
    Task, TaskId, TaskState,
};
use tauri::{AppHandle, Emitter, Manager};

const DEMO_ARRIVAL_DELAY: Duration = Duration::from_secs(12);

pub struct AppState {
    pub store: Arc<Store>,
}

impl AppState {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self {
            store: Arc::new(Store::open(path)?),
        })
    }

    pub async fn demo(dir: &Path) -> Result<(Self, TaskId), StoreError> {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        std::fs::create_dir_all(dir)?;
        let state = Self::open(&dir.join("crewdeck.db"))?;
        let arrival_task = seed_demo(&state.store.writer()).await?;
        Ok((state, arrival_task))
    }
}

fn command_error(error: &StoreError) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

async fn read<T, F>(store: &Arc<Store>, query: F) -> Result<T, CommandError>
where
    T: Send + 'static,
    F: FnOnce(&Reader) -> Result<T, StoreError> + Send + 'static,
{
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || store.reader().and_then(|reader| query(&reader)))
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?
        .map_err(|error| command_error(&error))
}

pub async fn snapshot(state: &AppState) -> Result<Snapshot, CommandError> {
    read(&state.store, Reader::snapshot).await
}

pub async fn submit_text(state: &AppState, input: SubmitText) -> Result<(Task, i64), CommandError> {
    let text = input.text.trim();
    if text.is_empty() {
        return Err(CommandError {
            message: "text must not be empty".to_owned(),
        });
    }
    let first_line = text.lines().next().unwrap_or_default().trim();
    let title = if first_line.chars().count() > 80 {
        let cut: String = first_line.chars().take(77).collect();
        format!("{cut}...")
    } else {
        first_line.to_owned()
    };
    let task = state
        .store
        .writer()
        .create_task(input.project_id, title, text)
        .await
        .map_err(|error| command_error(&error))?;
    let last_seq = read(&state.store, Reader::last_seq).await?;
    Ok((task, last_seq))
}

pub async fn answer_card(state: &AppState, input: AnswerCard) -> Result<(Card, i64), CommandError> {
    let writer = state.store.writer();
    let card_id = input.card_id;
    let card = read(&state.store, move |reader| reader.card(card_id))
        .await?
        .ok_or_else(|| CommandError {
            message: format!("card {card_id} not found"),
        })?;
    let answered = match card.shape {
        CardShape::Decision { .. } => {
            let option_id = input.option_id.ok_or_else(|| CommandError {
                message: "a decision card needs an option".to_owned(),
            })?;
            writer
                .answer_decision(card_id, option_id, input.note)
                .await
                .map_err(|error| command_error(&error))?
        }
        CardShape::Note => {
            if input.option_id.is_some() {
                return Err(CommandError {
                    message: "a note card takes no option".to_owned(),
                });
            }
            writer
                .acknowledge_note(card_id)
                .await
                .map_err(|error| command_error(&error))?
        }
    };
    let last_seq = read(&state.store, Reader::last_seq).await?;
    Ok((answered, last_seq))
}

pub async fn seed_demo(writer: &Writer) -> Result<TaskId, StoreError> {
    let project = writer.create_project("crewdeck", "~/work/crewdeck").await?;

    let mut waiting = Vec::new();
    for (title, brief) in [
        (
            "Merge the message inbox",
            "Finish the inbox work and bring the pull request home.",
        ),
        (
            "Check the tool server",
            "The tool server needed a full check pass before release.",
        ),
    ] {
        let task = writer.create_task(project.id, title, brief).await?;
        writer
            .transition_task(task.id, TaskState::Running, None)
            .await?;
        writer
            .transition_task(task.id, TaskState::Waiting, None)
            .await?;
        waiting.push(task);
    }
    let mut running = Vec::new();
    for (title, brief) in [
        (
            "Add the project switcher",
            "One menu to jump between projects.",
        ),
        ("Speed up the task list", "The task list redraws too often."),
        (
            "Write the Windows install notes",
            "Short notes for the Windows build.",
        ),
    ] {
        let task = writer.create_task(project.id, title, brief).await?;
        writer
            .transition_task(task.id, TaskState::Running, None)
            .await?;
        running.push(task);
    }
    for (title, brief) in [
        ("Draft the settings page", "The first settings page."),
        (
            "Rename the export command",
            "The export command needs a clearer name.",
        ),
    ] {
        writer.create_task(project.id, title, brief).await?;
    }
    let done = writer
        .create_task(project.id, "Set up the card deck", "The first card deck.")
        .await?;
    writer
        .transition_task(done.id, TaskState::Running, None)
        .await?;
    writer
        .transition_task(done.id, TaskState::Done, None)
        .await?;

    writer
        .emit_card(
            waiting[0].id,
            "Merge the message inbox?",
            "<p>All three checks pass. The review found nothing blocking.</p><p class=\"faint\">Messages now survive a restart and timers fire after the app was closed.</p>",
            CardShape::Decision {
                options: vec![
                    DecisionOption {
                        id: "merge".to_owned(),
                        label: "Merge".to_owned(),
                        recommended: true,
                    },
                    DecisionOption {
                        id: "show-pr".to_owned(),
                        label: "Show the PR".to_owned(),
                        recommended: false,
                    },
                    DecisionOption {
                        id: "not-now".to_owned(),
                        label: "Not now".to_owned(),
                        recommended: false,
                    },
                ],
                answer: None,
                expired_at_ms: None,
            },
        )
        .await?;
    writer
        .emit_card(
            waiting[1].id,
            "Checks passed on the tool server",
            "<p>Every check is green. The server is ready for the next step.</p>",
            CardShape::Note,
        )
        .await?;
    Ok(running[0].id)
}

pub async fn demo_arrival(store: &Arc<Store>, task_id: TaskId) -> Result<i64, CommandError> {
    let writer = store.writer();
    writer
        .transition_task(task_id, TaskState::Waiting, None)
        .await
        .map_err(|error| command_error(&error))?;
    writer
        .emit_card(
            task_id,
            "Show counts in the project switcher?",
            "<p>The switcher can show open work counts next to each project name.</p>",
            CardShape::Decision {
                options: vec![
                    DecisionOption {
                        id: "show-counts".to_owned(),
                        label: "Show counts".to_owned(),
                        recommended: true,
                    },
                    DecisionOption {
                        id: "keep-plain".to_owned(),
                        label: "Keep it plain".to_owned(),
                        recommended: false,
                    },
                ],
                answer: None,
                expired_at_ms: None,
            },
        )
        .await
        .map_err(|error| command_error(&error))?;
    read(store, Reader::last_seq).await
}

fn emit_changed(app: &AppHandle, last_seq: i64) {
    if let Err(error) = app.emit("store-changed", StoreChanged { last_seq }) {
        eprintln!("failed to emit store-changed: {error}");
    }
}

#[tauri::command(rename = "snapshot")]
async fn snapshot_command(state: tauri::State<'_, AppState>) -> Result<Snapshot, CommandError> {
    snapshot(&state).await
}

#[tauri::command(rename = "submit_text")]
async fn submit_text_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: SubmitText,
) -> Result<Task, CommandError> {
    let (task, last_seq) = submit_text(&state, input).await?;
    emit_changed(&app, last_seq);
    Ok(task)
}

#[tauri::command(rename = "answer_card")]
async fn answer_card_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: AnswerCard,
) -> Result<Card, CommandError> {
    let (card, last_seq) = answer_card(&state, input).await?;
    emit_changed(&app, last_seq);
    Ok(card)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() -> tauri::Result<()> {
    let demo = std::env::args().any(|arg| arg == "--demo");
    tauri::Builder::default()
        .setup(move |app| {
            let (state, arrival_task) = if demo {
                let dir = app.path().app_cache_dir()?.join("demo");
                let (state, arrival_task) = tauri::async_runtime::block_on(AppState::demo(&dir))
                    .map_err(std::io::Error::other)?;
                eprintln!("crewdeck: demo mode, seeded store in {}", dir.display());
                (state, Some(arrival_task))
            } else {
                let path = app.path().app_data_dir()?.join("crewdeck.db");
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                (AppState::open(&path)?, None)
            };
            app.manage(state);
            if let Some(task_id) = arrival_task {
                let handle = app.handle().clone();
                let store = Arc::clone(&app.state::<AppState>().store);
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(DEMO_ARRIVAL_DELAY).await;
                    match demo_arrival(&store, task_id).await {
                        Ok(last_seq) => {
                            eprintln!("crewdeck: demo arrival emitted store-changed");
                            emit_changed(&handle, last_seq);
                        }
                        Err(error) => eprintln!("demo arrival failed: {}", error.message),
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            snapshot_command,
            submit_text_command,
            answer_card_command
        ])
        .build(tauri::generate_context!())?
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                tauri::async_runtime::block_on(app.state::<AppState>().store.close());
            }
        });
    Ok(())
}

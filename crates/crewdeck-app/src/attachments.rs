use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_acp::{AcpRuntime, AgentProfile, AgentRuntime, CheckRequest};
use crewdeck_core::{command_error, read};
use crewdeck_store::check_attachment;
use crewdeck_types::{
    AgentKind, AttachmentContent, AttachmentId, ClipboardPicture, CommandError, DroppedFiles,
    FileDrag, MAX_ATTACHMENTS, NewAttachment, PICTURE_MAX_BYTES, PictureSupport, ProjectId,
    attachment_name, attachment_size, picture_refusal,
};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager};
use tokio::io::AsyncReadExt;

use crate::AppState;

const PICTURE_CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const PASTED_PICTURE: &str = "Pasted picture";

pub async fn attachment_content(
    state: &AppState,
    id: AttachmentId,
) -> Result<AttachmentContent, CommandError> {
    crewdeck_core::attachment_content(&state.store, id).await
}

pub(crate) async fn remember_picture_support(state: &AppState, agent: AgentKind, accepts: bool) {
    let known = read(&state.store, move |reader| reader.picture_support(agent)).await;
    if known.is_ok_and(|known| known == Some(accepts)) {
        return;
    }
    if let Err(error) = state
        .store
        .writer()
        .record_picture_support(agent, accepts)
        .await
    {
        eprintln!("crewdeck: picture support of {agent} could not be recorded: {error}");
    }
}

pub async fn picture_support(
    state: &AppState,
    crew: &[AgentProfile],
    project_id: ProjectId,
) -> Result<PictureSupport, CommandError> {
    let project = read(&state.store, move |reader| reader.project(project_id))
        .await?
        .ok_or_else(|| CommandError {
            message: format!("project {project_id} not found"),
        })?;
    let (agent, location) = project.next_builder(&[], None);
    if let Some(reason) = picture_refusal(agent, location, None) {
        return Ok(PictureSupport::Refused { reason });
    }
    if read(&state.store, move |reader| reader.picture_support(agent)).await? == Some(true) {
        return Ok(PictureSupport::Accepted);
    }
    let accepts = match ask_agent(state, crew, agent).await {
        Ok(accepts) => accepts,
        Err(reason) => {
            return Ok(PictureSupport::Unknown {
                reason: format!(
                    "crewdeck could not check whether {} accepts pictures: {reason}. If it does not, the message is not passed on without the picture, and the assistant tells you.",
                    agent.title()
                ),
            });
        }
    };
    remember_picture_support(state, agent, accepts).await;
    Ok(match picture_refusal(agent, location, Some(accepts)) {
        Some(reason) => PictureSupport::Refused { reason },
        None => PictureSupport::Accepted,
    })
}

async fn ask_agent(
    state: &AppState,
    crew: &[AgentProfile],
    agent: AgentKind,
) -> Result<bool, String> {
    let profile = crew
        .iter()
        .find(|profile| profile.agent == agent)
        .ok_or_else(|| "it is not set up".to_owned())?;
    let scratch = state
        .check_root
        .join("agent-check")
        .join(format!("{agent}-pictures"));
    let request = CheckRequest {
        cwd: scratch.join("cwd"),
        state_dir: scratch.join("state"),
    };
    for dir in [&request.cwd, &request.state_dir] {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|error| error.to_string())?;
    }
    let runtime = AcpRuntime::new(profile.clone());
    match tokio::time::timeout(PICTURE_CHECK_TIMEOUT, runtime.check(request)).await {
        Ok(Ok(report)) => Ok(report.accepts_pictures),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("the check timed out".to_owned()),
    }
}

#[derive(Default)]
pub(crate) struct DroppedPaths(Mutex<Vec<PathBuf>>);

impl DroppedPaths {
    fn replace(&self, paths: Vec<PathBuf>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = paths;
    }

    pub(crate) fn take(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

pub(crate) fn file_drag(app: &AppHandle, event: &DragDropEvent) {
    let drag = match event {
        DragDropEvent::Enter { paths, .. } if !paths.is_empty() => FileDrag::Over,
        DragDropEvent::Drop { paths, .. } if !paths.is_empty() => {
            app.state::<DroppedPaths>().replace(paths.clone());
            FileDrag::Dropped
        }
        DragDropEvent::Leave => FileDrag::Left,
        _ => return,
    };
    if let Err(error) = app.emit("file-drag", drag) {
        eprintln!("crewdeck: file-drag event failed: {error}");
    }
}

pub async fn read_dropped(paths: Vec<PathBuf>) -> DroppedFiles {
    let mut dropped = DroppedFiles::default();
    let left_out = paths.len().saturating_sub(MAX_ATTACHMENTS);
    for path in paths.into_iter().take(MAX_ATTACHMENTS) {
        match read_dropped_file(&path).await {
            Ok(file) => dropped.files.push(file),
            Err(problem) => dropped.problems.push(problem),
        }
    }
    if left_out > 0 {
        dropped.problems.push(format!(
            "A message can have at most {MAX_ATTACHMENTS} attachments, so {left_out} of the dropped files were not read."
        ));
    }
    dropped
}

async fn read_dropped_file(path: &Path) -> Result<NewAttachment, String> {
    let name = attachment_name(&path.to_string_lossy());
    let unreadable = |error: std::io::Error| format!("\"{name}\" could not be read: {error}.");
    let found = tokio::fs::metadata(path).await.map_err(unreadable)?;
    if !found.is_file() {
        return Err(format!(
            "\"{name}\" is not a file. Folders cannot be attached."
        ));
    }
    let limit = PICTURE_MAX_BYTES as u64;
    if found.len() > limit {
        return Err(format!(
            "\"{name}\" is {}, and an attachment can be at most {}.",
            attachment_size(usize::try_from(found.len()).unwrap_or(usize::MAX)),
            attachment_size(PICTURE_MAX_BYTES)
        ));
    }
    let mut content = Vec::new();
    tokio::fs::File::open(path)
        .await
        .map_err(unreadable)?
        .take(limit + 1)
        .read_to_end(&mut content)
        .await
        .map_err(unreadable)?;
    check_attachment(&name, &content).map_err(|error| format!("{error}."))?;
    Ok(NewAttachment {
        base64: BASE64.encode(content),
        name,
    })
}

pub fn checked_picture(content: &[u8]) -> Result<ClipboardPicture, CommandError> {
    let media_type =
        check_attachment(PASTED_PICTURE, content).map_err(|error| command_error(&error.into()))?;
    Ok(ClipboardPicture {
        base64: media_type.is_picture().then(|| BASE64.encode(content)),
    })
}

#[cfg(any(target_os = "macos", windows))]
#[expect(
    clippy::unused_async,
    reason = "the page gets pasted pictures itself on this system, and the command keeps one signature"
)]
pub(crate) async fn clipboard_picture(_app: &AppHandle) -> Result<ClipboardPicture, CommandError> {
    Ok(ClipboardPicture { base64: None })
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) async fn clipboard_picture(app: &AppHandle) -> Result<ClipboardPicture, CommandError> {
    let (reply, answer) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || linux::request_picture(reply))
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    match tokio::time::timeout(linux::CLIPBOARD_TIMEOUT, answer).await {
        Ok(Ok(Some(content))) => checked_picture(&content),
        Ok(Ok(None) | Err(_)) => Ok(ClipboardPicture { base64: None }),
        Err(_) => Err(CommandError {
            message: "The clipboard did not hand over its picture in time.".to_owned(),
        }),
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod linux {
    use std::time::Duration;

    use gtk::Clipboard;
    use gtk::gdk::{Atom, SELECTION_CLIPBOARD};
    use tokio::sync::oneshot::Sender;

    pub(super) const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(10);
    const AS_COPIED: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

    pub(super) fn request_picture(reply: Sender<Option<Vec<u8>>>) {
        request_as_copied(&Clipboard::get(&SELECTION_CLIPBOARD), &AS_COPIED, reply);
    }

    fn request_as_copied(
        clipboard: &Clipboard,
        kinds: &'static [&'static str],
        reply: Sender<Option<Vec<u8>>>,
    ) {
        let Some((kind, others)) = kinds.split_first() else {
            clipboard.request_image(move |_, picture| {
                let png = picture.and_then(|picture| picture.save_to_bufferv("png", &[]).ok());
                let _ = reply.send(png);
            });
            return;
        };
        clipboard.request_contents(&Atom::intern(kind), move |clipboard, data| {
            if data.length() > 0 {
                let _ = reply.send(Some(data.data()));
            } else {
                request_as_copied(clipboard, others, reply);
            }
        });
    }
}

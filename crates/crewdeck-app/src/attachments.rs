use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_acp::{AgentProfile, AgentRuntime, CheckRequest};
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
#[cfg(any(test, not(any(target_os = "macos", windows))))]
const PASTE_KEPT: Duration = Duration::from_secs(10);
#[cfg(any(test, not(any(target_os = "macos", windows))))]
const PASTE_MISSING: &str =
    "crewdeck reads a picture from the clipboard only right after you paste. Paste it again.";
const DROP_KEPT: Duration = Duration::from_secs(10);
const DROP_READ_LIMIT: Duration = Duration::from_secs(20);
const DROP_MISSED: &str =
    "Files you dropped were not read in time, so they are not attached. Drop them again.";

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
    let runtime = state.checks.runtime(profile.clone());
    match tokio::time::timeout(PICTURE_CHECK_TIMEOUT, runtime.check(request)).await {
        Ok(Ok(report)) => Ok(report.accepts_pictures),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("the check timed out".to_owned()),
    }
}

#[derive(Default)]
struct Drops {
    #[cfg(any(test, not(any(target_os = "macos", windows))))]
    own_drag_runs: bool,
    from_own_drag: bool,
    waiting: Vec<(Instant, Vec<PathBuf>)>,
}

#[derive(Default)]
pub(crate) struct DroppedPaths(Mutex<Drops>);

impl DroppedPaths {
    fn lock(&self) -> MutexGuard<'_, Drops> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(any(test, not(any(target_os = "macos", windows))))]
    fn own_drag(&self, runs: bool) {
        self.lock().own_drag_runs = runs;
    }

    #[cfg(any(test, not(any(target_os = "macos", windows))))]
    fn data_arrived(&self, from_this_app: bool) {
        let mut drops = self.lock();
        drops.from_own_drag = from_this_app || drops.own_drag_runs;
    }

    fn see(&self, event: &DragDropEvent, now: Instant) -> Option<FileDrag> {
        let mut drops = self.lock();
        if drops.from_own_drag {
            return None;
        }
        match event {
            DragDropEvent::Enter { paths, .. } if !paths.is_empty() => Some(FileDrag::Over),
            DragDropEvent::Drop { paths, .. } if !paths.is_empty() => {
                drops.waiting.push((now, paths.clone()));
                Some(FileDrag::Dropped)
            }
            DragDropEvent::Leave => Some(FileDrag::Left),
            _ => None,
        }
    }

    fn take(&self, now: Instant) -> (Vec<PathBuf>, bool) {
        let (fresh, missed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.lock().waiting)
            .into_iter()
            .partition(|(at, _)| now.duration_since(*at) <= DROP_KEPT);
        let paths = fresh.into_iter().flat_map(|(_, paths)| paths).collect();
        (paths, !missed.is_empty())
    }

    pub(crate) async fn read(&self) -> DroppedFiles {
        let (paths, missed) = self.take(Instant::now());
        let mut dropped = read_dropped(paths).await;
        if missed {
            dropped.problems.push(DROP_MISSED.to_owned());
        }
        dropped
    }
}

pub(crate) fn file_drag(app: &AppHandle, event: &DragDropEvent) {
    let Some(drag) = app.state::<DroppedPaths>().see(event, Instant::now()) else {
        return;
    };
    if let Err(error) = app.emit("file-drag", drag) {
        eprintln!("crewdeck: file-drag event failed: {error}");
    }
}

pub async fn read_dropped(paths: Vec<PathBuf>) -> DroppedFiles {
    let mut dropped = DroppedFiles::default();
    let deadline = tokio::time::Instant::now() + DROP_READ_LIMIT;
    let left_out = paths.len().saturating_sub(MAX_ATTACHMENTS);
    for path in paths.into_iter().take(MAX_ATTACHMENTS) {
        let name = attachment_name(&path.to_string_lossy());
        match in_time(&name, deadline, read_dropped_file(&path, &name)).await {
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

async fn in_time<T>(
    name: &str,
    deadline: tokio::time::Instant,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout_at(deadline, work)
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "\"{name}\" could not be read in time. Check that its drive answers, then drop it again."
            ))
        })
}

fn check_found(name: &str, found: &std::fs::Metadata) -> Result<(), String> {
    if found.is_symlink() {
        return Err(format!(
            "\"{name}\" is a link to another file, and crewdeck does not follow links. Drop the file itself."
        ));
    }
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
    Ok(())
}

async fn read_dropped_file(path: &Path, name: &str) -> Result<NewAttachment, String> {
    let unreadable = |error: std::io::Error| format!("\"{name}\" could not be read: {error}.");
    let found = tokio::fs::symlink_metadata(path)
        .await
        .map_err(unreadable)?;
    check_found(name, &found)?;
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    let file = options.open(path).await.map_err(unreadable)?;
    check_found(name, &file.metadata().await.map_err(unreadable)?)?;
    let mut content = Vec::new();
    file.take(PICTURE_MAX_BYTES as u64 + 1)
        .read_to_end(&mut content)
        .await
        .map_err(unreadable)?;
    let file = NewAttachment {
        base64: BASE64.encode(&content),
        name: name.to_owned(),
    };
    let checked_name = name.to_owned();
    tokio::task::spawn_blocking(move || check_attachment(&checked_name, &content))
        .await
        .map_err(|error| format!("\"{name}\" could not be checked: {error}."))?
        .map_err(|error| format!("{error}."))?;
    Ok(file)
}

#[cfg(any(test, not(any(target_os = "macos", windows))))]
#[derive(Default)]
pub(crate) struct Pastes(Mutex<Vec<Instant>>);

#[cfg(any(test, not(any(target_os = "macos", windows))))]
impl Pastes {
    fn lock(&self) -> MutexGuard<'_, Vec<Instant>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn user_pasted(&self, now: Instant) {
        let mut pastes = self.lock();
        pastes.retain(|at| now.duration_since(*at) <= PASTE_KEPT);
        pastes.push(now);
    }

    fn take(&self, now: Instant) -> Result<(), CommandError> {
        let mut pastes = self.lock();
        pastes.retain(|at| now.duration_since(*at) <= PASTE_KEPT);
        if pastes.is_empty() {
            return Err(CommandError {
                message: PASTE_MISSING.to_owned(),
            });
        }
        pastes.remove(0);
        Ok(())
    }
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
    app.state::<Pastes>().take(Instant::now())?;
    let (reply, answer) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || linux::request_picture(reply))
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    match tokio::time::timeout(linux::CLIPBOARD_TIMEOUT, answer).await {
        Ok(Ok(Some(content))) => tokio::task::spawn_blocking(move || checked_picture(&content))
            .await
            .map_err(|error| CommandError {
                message: format!("The picture could not be checked: {error}"),
            })?,
        Ok(Ok(None) | Err(_)) => Ok(ClipboardPicture { base64: None }),
        Err(_) => Err(CommandError {
            message: "The clipboard did not hand over its picture in time.".to_owned(),
        }),
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn watch_page(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    window.with_webview(move |webview| {
        linux::watch_own_drags(&webview.inner(), &app);
        linux::watch_pastes(&webview.inner(), &app);
    })
}

#[cfg(not(any(target_os = "macos", windows)))]
mod linux {
    use std::time::{Duration, Instant};

    use gtk::gdk::{Atom, ModifierType, SELECTION_CLIPBOARD, keys::constants};
    use gtk::gio::SimpleAction;
    use gtk::glib::{Propagation, dgettext};
    use gtk::prelude::{ActionExt, DragContextExtManual, IsA, ObjectExt, TextViewExt, WidgetExt};
    use gtk::{Clipboard, TextView};
    use tauri::{AppHandle, Manager};
    use tokio::sync::oneshot::Sender;
    use webkit2gtk::{
        ContextMenuAction, ContextMenuExt, ContextMenuItem, ContextMenuItemExt, WebView, WebViewExt,
    };

    use super::{DroppedPaths, Pastes};

    pub(super) const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(10);
    const AS_COPIED: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
    const WEBKIT_TEXTS: &str = "WebKitGTK-4.1";

    pub(super) fn watch_own_drags(page: &impl IsA<gtk::Widget>, app: &AppHandle) {
        let drops = app.clone();
        page.connect_drag_begin(move |_, _| drops.state::<DroppedPaths>().own_drag(true));
        let drops = app.clone();
        page.connect_drag_end(move |_, _| drops.state::<DroppedPaths>().own_drag(false));
        let drops = app.clone();
        page.connect_drag_data_received(move |_, drag, _, _, _, _, _| {
            let from_this_app = drag.drag_get_source_widget().is_some();
            drops.state::<DroppedPaths>().data_arrived(from_this_app);
        });
    }

    pub(super) fn watch_pastes(page: &WebView, app: &AppHandle) {
        let pasted = {
            let app = app.clone();
            move || app.state::<Pastes>().user_pasted(Instant::now())
        };
        let shortcuts = TextView::new();
        let by_shortcut = pasted.clone();
        shortcuts.connect_paste_clipboard(move |shortcuts| {
            shortcuts.stop_signal_emission_by_name("paste-clipboard");
            by_shortcut();
        });
        let as_text = pasted.clone();
        page.connect_key_press_event(move |_, key| {
            let held = key.state() & gtk::accelerator_get_default_mod_mask();
            if held == ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK
                && key.keyval().to_upper() == constants::V
            {
                as_text();
            } else {
                gtk::bindings_activate_event(&shortcuts, &mut key.clone());
            }
            Propagation::Proceed
        });
        page.connect_button_press_event({
            let by_middle_click = pasted.clone();
            move |_, click| {
                if click.button() == gtk::gdk::BUTTON_MIDDLE {
                    by_middle_click();
                }
                Propagation::Proceed
            }
        });
        page.connect_context_menu(move |page, menu, _, _| {
            for (position, item) in (0..).zip(menu.items()) {
                if item.stock_action() == ContextMenuAction::Paste
                    && let Some(paste) = item.gaction()
                {
                    let watched = SimpleAction::new("crewdeck-paste", None);
                    watched.set_enabled(paste.is_enabled());
                    let (page, from_menu) = (page.clone(), pasted.clone());
                    watched.connect_activate(move |_, _| {
                        from_menu();
                        page.execute_editing_command("Paste");
                    });
                    let label = dgettext(Some(WEBKIT_TEXTS), "_Paste");
                    menu.remove(&item);
                    menu.insert(
                        &ContextMenuItem::from_gaction(&watched, &label, None),
                        position,
                    );
                }
            }
            false
        });
    }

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

#[cfg(test)]
mod tests {
    use tauri::PhysicalPosition;

    use super::*;

    fn drop_of(name: &str) -> DragDropEvent {
        DragDropEvent::Drop {
            paths: vec![PathBuf::from(name)],
            position: PhysicalPosition::new(0.0, 0.0),
        }
    }

    #[test]
    fn a_drag_that_began_in_the_app_names_no_file() {
        let (drops, now) = (DroppedPaths::default(), Instant::now());
        for (runs, from_this_app) in [(true, false), (false, true), (true, true)] {
            drops.own_drag(runs);
            drops.data_arrived(from_this_app);
            drops.own_drag(false);
            assert_eq!(drops.see(&drop_of("/etc/hostname"), now), None);
            assert_eq!(drops.take(now), (Vec::new(), false));
        }
        drops.data_arrived(false);
        assert_eq!(drops.see(&drop_of("a.txt"), now), Some(FileDrag::Dropped));
        assert_eq!(drops.take(now), (vec![PathBuf::from("a.txt")], false));
    }

    #[test]
    fn the_clipboard_is_read_once_for_each_paste_and_never_without_one() {
        let (pastes, now) = (Pastes::default(), Instant::now());
        let refused = pastes.take(now).unwrap_err();
        assert!(refused.message.contains("only right after you paste"));
        pastes.user_pasted(now);
        pastes.user_pasted(now);
        assert!(pastes.take(now).is_ok());
        assert!(pastes.take(now).is_ok());
        assert!(pastes.take(now).is_err());
        pastes.user_pasted(now);
        let late = now + PASTE_KEPT + Duration::from_millis(1);
        assert!(pastes.take(late).is_err());
    }

    #[test]
    fn two_quick_drops_are_both_read_once() {
        let (drops, now) = (DroppedPaths::default(), Instant::now());
        drops.see(&drop_of("a.txt"), now);
        drops.see(&drop_of("b.txt"), now);
        let both = vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")];
        assert_eq!(drops.take(now), (both, false));
        assert_eq!(drops.take(now), (Vec::new(), false));
    }

    #[test]
    fn a_drop_cannot_be_read_long_after_it_happened() {
        let (drops, now) = (DroppedPaths::default(), Instant::now());
        drops.see(&drop_of("a.txt"), now);
        let late = now + DROP_KEPT + Duration::from_millis(1);
        assert_eq!(drops.take(late), (Vec::new(), true));
        assert_eq!(drops.take(late), (Vec::new(), false));
    }

    #[tokio::test]
    async fn a_file_that_never_answers_is_refused_with_its_name() {
        let refused = in_time::<()>(
            "slow.txt",
            tokio::time::Instant::now(),
            std::future::pending(),
        )
        .await
        .unwrap_err();
        assert!(refused.starts_with("\"slow.txt\" could not be read in time"));
    }
}

use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::utils::config::WindowConfig;
use tauri::webview::{Webview, WebviewWindowBuilder};
use tauri::{AppHandle, Manager, WebviewWindow};

pub const MAIN_WINDOW: &str = "main";
const WINDOW_FILE: &str = "window.json";
const LAYOUT_SETTLE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct SavedWindow {
    width: u32,
    height: u32,
    maximized: bool,
}

impl SavedWindow {
    fn load(dir: &Path) -> Option<Self> {
        let text = fs::read(dir.join(WINDOW_FILE)).ok()?;
        serde_json::from_slice(&text).ok()
    }

    fn save(self, dir: &Path) -> std::io::Result<()> {
        fs::write(dir.join(WINDOW_FILE), serde_json::to_vec(&self)?)
    }

    fn fitted(self, smallest: (u32, u32), screen: Option<(u32, u32)>) -> Self {
        let (screen_width, screen_height) = screen.unwrap_or((self.width, self.height));
        Self {
            width: self.width.min(screen_width).max(smallest.0),
            height: self.height.min(screen_height).max(smallest.1),
            ..self
        }
    }
}

fn observed(
    last: Option<SavedWindow>,
    size: (u32, u32),
    maximized: bool,
    smallest: (u32, u32),
) -> Option<SavedWindow> {
    if maximized {
        let (width, height) = last.map_or(size, |last| (last.width, last.height));
        return Some(SavedWindow {
            width,
            height,
            maximized,
        });
    }
    if size.0 < smallest.0 || size.1 < smallest.1 {
        return last;
    }
    Some(SavedWindow {
        width: size.0,
        height: size.1,
        maximized,
    })
}

#[derive(Default)]
pub struct WindowSlot(Mutex<Option<SavedWindow>>);

#[derive(Debug, Clone, Copy)]
struct WindowAnswer {
    focused: bool,
    visible: bool,
    minimized: bool,
}

#[derive(Default)]
pub struct FocusSlot(Mutex<Option<bool>>);

impl FocusSlot {
    pub fn record(&self, focused: bool) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(focused);
    }

    fn in_front(&self, window: WindowAnswer) -> bool {
        let last_event = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        last_event.unwrap_or(window.focused) && window.visible && !window.minimized
    }
}

fn main_config(app: &AppHandle) -> tauri::Result<WindowConfig> {
    app.config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW)
        .cloned()
        .ok_or(tauri::Error::WindowNotFound)
}

fn smallest_size(config: &WindowConfig) -> (u32, u32) {
    (
        config.min_width.unwrap_or_default() as u32,
        config.min_height.unwrap_or_default() as u32,
    )
}

fn screen_size(app: &AppHandle) -> tauri::Result<Option<(u32, u32)>> {
    let monitor = match app.primary_monitor()? {
        Some(monitor) => Some(monitor),
        None => app.available_monitors()?.into_iter().next(),
    };
    Ok(monitor.map(|monitor| {
        let size = monitor
            .work_area()
            .size
            .to_logical::<u32>(monitor.scale_factor());
        (size.width, size.height)
    }))
}

pub fn open(app: &AppHandle, data_dir: &Path) -> tauri::Result<()> {
    let config = main_config(app)?;
    let mut builder = WebviewWindowBuilder::from_config(app, &config)?;
    if let Some(saved) = SavedWindow::load(data_dir) {
        let fitted = saved.fitted(smallest_size(&config), screen_size(app)?);
        builder = builder
            .inner_size(f64::from(fitted.width), f64::from(fitted.height))
            .maximized(fitted.maximized)
            .prevent_overflow();
        *app.state::<WindowSlot>()
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(fitted);
    }
    let window = builder.build()?;
    #[cfg(not(any(target_os = "macos", windows)))]
    crate::attachments::watch_own_drags(&window)?;
    #[cfg(any(target_os = "macos", windows))]
    drop(window);
    Ok(())
}

fn observe(app: &AppHandle, window: &WebviewWindow) -> tauri::Result<()> {
    if window.is_minimized()? || window.is_fullscreen()? {
        return Ok(());
    }
    let webview: &Webview = window.as_ref();
    let size = webview.size()?.to_logical::<u32>(window.scale_factor()?);
    let maximized = window.is_maximized()?;
    let smallest = smallest_size(&main_config(app)?);
    let slot = app.state::<WindowSlot>();
    let mut last = slot.0.lock().unwrap_or_else(PoisonError::into_inner);
    *last = observed(*last, (size.width, size.height), maximized, smallest);
    Ok(())
}

pub fn in_front(app: &AppHandle) -> bool {
    app.get_webview_window(MAIN_WINDOW).is_some_and(|window| {
        app.state::<FocusSlot>().in_front(WindowAnswer {
            focused: window.is_focused().unwrap_or(false),
            visible: window.is_visible().unwrap_or(false),
            minimized: window.is_minimized().unwrap_or(true),
        })
    })
}

pub fn remember(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW)
        && let Err(error) = observe(app, &window)
    {
        eprintln!("crewdeck: the window size could not be read: {error}");
    }
}

pub fn remember_once_settled(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(LAYOUT_SETTLE).await;
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || remember(&handle));
    });
}

pub fn save(app: &AppHandle, data_dir: &Path) {
    let last = *app
        .state::<WindowSlot>()
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(last) = last
        && let Err(error) = last.save(data_dir)
    {
        eprintln!("crewdeck: the window size could not be saved: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALLEST: (u32, u32) = (960, 640);

    fn saved(width: u32, height: u32, maximized: bool) -> SavedWindow {
        SavedWindow {
            width,
            height,
            maximized,
        }
    }

    const SHOWN: WindowAnswer = WindowAnswer {
        focused: false,
        visible: true,
        minimized: false,
    };

    #[test]
    fn a_window_whose_web_view_took_the_focus_is_in_front() {
        let focus = FocusSlot::default();
        focus.record(true);
        assert!(focus.in_front(SHOWN));
    }

    #[test]
    fn a_window_that_lost_the_focus_is_not_in_front_until_it_returns() {
        let focus = FocusSlot::default();
        focus.record(true);
        focus.record(false);
        assert!(!focus.in_front(SHOWN));
        assert!(!focus.in_front(WindowAnswer {
            focused: true,
            ..SHOWN
        }));
        focus.record(true);
        assert!(focus.in_front(SHOWN));
    }

    #[test]
    fn without_a_focus_event_the_window_answers_itself() {
        let focus = FocusSlot::default();
        assert!(!focus.in_front(SHOWN));
        assert!(focus.in_front(WindowAnswer {
            focused: true,
            ..SHOWN
        }));
    }

    #[test]
    fn a_minimized_or_hidden_window_is_not_in_front_while_focused() {
        let focus = FocusSlot::default();
        for last_event in [None, Some(true)] {
            if let Some(focused) = last_event {
                focus.record(focused);
            }
            for window in [
                WindowAnswer {
                    focused: true,
                    minimized: true,
                    ..SHOWN
                },
                WindowAnswer {
                    focused: true,
                    visible: false,
                    ..SHOWN
                },
            ] {
                assert!(!focus.in_front(window), "{last_event:?} {window:?}");
            }
        }
    }

    #[test]
    fn a_saved_window_is_read_back_from_its_own_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        saved(1200, 700, true).save(dir.path()).unwrap();
        assert_eq!(SavedWindow::load(dir.path()), Some(saved(1200, 700, true)));
        assert_eq!(SavedWindow::load(other.path()), None);
    }

    #[test]
    fn damaged_saved_data_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        for text in [
            "",
            "{\"width\":12",
            "[]",
            "{\"width\":-5,\"height\":700,\"maximized\":false}",
            "{\"width\":1200}",
        ] {
            fs::write(dir.path().join(WINDOW_FILE), text).unwrap();
            assert_eq!(SavedWindow::load(dir.path()), None, "{text}");
        }
    }

    #[test]
    fn a_saved_size_that_fits_is_kept() {
        assert_eq!(
            saved(1200, 700, true).fitted(SMALLEST, Some((1280, 800))),
            saved(1200, 700, true)
        );
        assert_eq!(
            saved(1200, 700, false).fitted(SMALLEST, None),
            saved(1200, 700, false)
        );
    }

    #[test]
    fn a_saved_size_larger_than_the_screen_is_fitted_to_it() {
        assert_eq!(
            saved(3000, 2000, false).fitted(SMALLEST, Some((1280, 800))),
            saved(1280, 800, false)
        );
    }

    #[test]
    fn a_saved_size_never_goes_below_the_minimum() {
        assert_eq!(
            saved(10, 0, false).fitted(SMALLEST, Some((800, 600))),
            saved(960, 640, false)
        );
    }

    #[test]
    fn maximizing_keeps_the_last_normal_size() {
        assert_eq!(
            observed(Some(saved(1200, 700, false)), (1280, 800), true, SMALLEST),
            Some(saved(1200, 700, true))
        );
    }

    #[test]
    fn a_normal_resize_replaces_the_last_window() {
        assert_eq!(
            observed(Some(saved(1200, 700, true)), (1100, 650), false, SMALLEST),
            Some(saved(1100, 650, false))
        );
    }

    #[test]
    fn a_size_seen_before_layout_is_ignored() {
        assert_eq!(
            observed(Some(saved(1200, 700, false)), (1, 1), false, SMALLEST),
            Some(saved(1200, 700, false))
        );
    }
}

use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crewdeck_types::{CommandError, UpdateBlock, UpdateStep, UpdateView};
use tauri::utils::config::BundleType;
use tauri::{AppHandle, Emitter, Manager, Runtime, Url};
use tauri_plugin_updater::{Error as UpdaterError, Update, UpdaterExt};

const MANIFEST_PATH: &str = "latest/download/latest.json";
const DOWNLOAD_PATH: &str = "download/";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

type BeforeInstaller = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, thiserror::Error)]
enum UpdateError {
    #[error(transparent)]
    Updater(#[from] UpdaterError),
    #[error("the updater has no release address")]
    NoReleaseAddress,
    #[error("the update is at {0}, which is not a crewdeck release")]
    OtherSource(Url),
}

#[derive(Default)]
struct Progress {
    step: Option<UpdateStep>,
    found: Option<Update>,
    installing: bool,
    quitting: bool,
}

pub struct Updates {
    target: Result<String, UpdateBlock>,
    before_installer: BeforeInstaller,
    closed_for_installer: Arc<AtomicBool>,
    progress: Mutex<Progress>,
}

pub struct ReadyUpdate {
    update: Update,
    package: Vec<u8>,
}

impl ReadyUpdate {
    pub fn package(&self) -> &[u8] {
        &self.package
    }
}

impl Updates {
    pub fn new(
        target: Result<String, UpdateBlock>,
        before_installer: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let closed_for_installer = Arc::new(AtomicBool::new(false));
        let closed = Arc::clone(&closed_for_installer);
        Self {
            target,
            before_installer: Arc::new(move || {
                closed.store(true, Ordering::SeqCst);
                before_installer();
            }),
            closed_for_installer,
            progress: Mutex::default(),
        }
    }

    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin_check(&self) -> bool {
        let mut progress = self.progress();
        let busy = matches!(
            progress.step,
            Some(
                UpdateStep::Checking
                    | UpdateStep::Downloading { .. }
                    | UpdateStep::Installing { .. }
            )
        );
        if busy || self.target.is_err() {
            return false;
        }
        progress.found = None;
        progress.step = Some(UpdateStep::Checking);
        true
    }

    fn begin_download(&self) -> Option<Update> {
        let mut progress = self.progress();
        let update = progress.found.take()?;
        progress.step = Some(UpdateStep::Downloading {
            version: update.version.clone(),
            percent: None,
        });
        Some(update)
    }

    fn begin_install(&self) -> bool {
        let mut progress = self.progress();
        progress.installing = !progress.quitting;
        progress.installing
    }

    fn end_install(&self) -> bool {
        let mut progress = self.progress();
        progress.installing = false;
        progress.quitting
    }

    pub fn begin_quit(&self) -> bool {
        let mut progress = self.progress();
        progress.quitting = true;
        !progress.installing
    }
}

fn update_target(
    bundle: Option<&BundleType>,
    in_app_image: bool,
    in_app_bundle: bool,
) -> Result<String, UpdateBlock> {
    let arch = std::env::consts::ARCH;
    match bundle {
        Some(BundleType::AppImage) if in_app_image => Ok(format!("linux-{arch}-appimage")),
        Some(BundleType::AppImage) => Err(UpdateBlock::UnpackedAppImage),
        Some(BundleType::Deb) => Err(UpdateBlock::DebianPackage),
        Some(BundleType::Nsis) => Ok(format!("windows-{arch}-nsis")),
        Some(BundleType::App) if in_app_bundle => Ok(format!("darwin-{arch}-app")),
        _ => Err(UpdateBlock::NotInstalled),
    }
}

pub fn installed_target<R: Runtime>(app: &AppHandle<R>) -> Result<String, UpdateBlock> {
    #[cfg(target_os = "linux")]
    let in_app_image = app.env().appimage.is_some();
    #[cfg(not(target_os = "linux"))]
    let in_app_image = false;
    let in_app_bundle = tauri::process::current_binary(&app.env()).is_ok_and(|program| {
        program
            .parent()
            .is_some_and(|folder| folder.ends_with("Contents/MacOS"))
    });
    update_target(
        tauri::utils::platform::bundle_type().as_ref(),
        in_app_image,
        in_app_bundle,
    )
}

pub fn update_view<R: Runtime>(app: &AppHandle<R>) -> UpdateView {
    let updates = app.state::<Updates>();
    let step = updates.progress().step.clone();
    UpdateView {
        version: app.package_info().version.to_string(),
        block: updates.target.as_ref().err().copied(),
        step: step.unwrap_or(UpdateStep::Idle),
    }
}

fn announce<R: Runtime>(app: &AppHandle<R>) {
    if let Err(error) = app.emit("update-changed", update_view(app)) {
        eprintln!("failed to emit update-changed: {error}");
    }
}

fn move_to<R: Runtime>(app: &AppHandle<R>, step: UpdateStep) {
    app.state::<Updates>().progress().step = Some(step);
    announce(app);
}

fn fail<R: Runtime>(app: &AppHandle<R>, error: &UpdateError, message: String) {
    eprintln!("crewdeck: the update stopped: {error}");
    move_to(app, UpdateStep::Failed { message });
}

fn releases_address<R: Runtime>(app: &AppHandle<R>) -> Option<Url> {
    app.config()
        .plugins
        .0
        .get("updater")?
        .get("endpoints")?
        .get(0)?
        .as_str()?
        .strip_suffix(MANIFEST_PATH)?
        .parse()
        .ok()
}

async fn find_update<R: Runtime>(
    app: &AppHandle<R>,
    target: &str,
) -> Result<Option<Update>, UpdateError> {
    let releases = releases_address(app).ok_or(UpdateError::NoReleaseAddress)?;
    let https_only = releases.scheme() == "https";
    let before_installer = Arc::clone(&app.state::<Updates>().before_installer);
    let update = app
        .updater_builder()
        .target(target)
        .timeout(CHECK_TIMEOUT)
        .configure_client(move |client| {
            client
                .https_only(https_only)
                .connect_timeout(CONNECT_TIMEOUT)
                .read_timeout(STALL_TIMEOUT)
        })
        .on_before_exit(move || before_installer())
        .build()?
        .check()
        .await?;
    match update {
        Some(update)
            if !update
                .download_url
                .as_str()
                .starts_with(&format!("{releases}{DOWNLOAD_PATH}")) =>
        {
            Err(UpdateError::OtherSource(update.download_url))
        }
        found => Ok(found),
    }
}

pub async fn check_for_update<R: Runtime>(app: &AppHandle<R>) -> UpdateView {
    let updates = app.state::<Updates>();
    if let Ok(target) = &updates.target
        && updates.begin_check()
    {
        announce(app);
        match find_update(app, target).await {
            Ok(Some(update)) => {
                let version = update.version.clone();
                updates.progress().found = Some(update);
                move_to(app, UpdateStep::Available { version });
            }
            Ok(None) => move_to(app, UpdateStep::UpToDate),
            Err(error) => fail(app, &error, check_message(&error)),
        }
    }
    update_view(app)
}

fn percent_done(received: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    u8::try_from(received.min(total).saturating_mul(100) / total).ok()
}

pub async fn download_update<R: Runtime>(app: &AppHandle<R>) -> Option<ReadyUpdate> {
    let update = app.state::<Updates>().begin_download()?;
    announce(app);
    let mut received = 0;
    let mut shown = None;
    let downloaded = update
        .download(
            |chunk, total| {
                received += chunk as u64;
                let percent = percent_done(received, total);
                if percent != shown {
                    shown = percent;
                    move_to(
                        app,
                        UpdateStep::Downloading {
                            version: update.version.clone(),
                            percent,
                        },
                    );
                }
            },
            || {},
        )
        .await;
    match downloaded {
        Ok(package) => Some(ReadyUpdate { update, package }),
        Err(error) => {
            let error = UpdateError::from(error);
            let message = download_message(&error, &app.package_info().version.to_string());
            fail(app, &error, message);
            None
        }
    }
}

pub async fn install_update(app: AppHandle) -> UpdateView {
    let Some(ReadyUpdate { update, package }) = download_update(&app).await else {
        return update_view(&app);
    };
    if !app.state::<Updates>().begin_install() {
        return update_view(&app);
    }
    move_to(
        &app,
        UpdateStep::Installing {
            version: update.version.clone(),
        },
    );
    let installed = tauri::async_runtime::spawn_blocking(move || update.install(package))
        .await
        .unwrap_or_else(|error| Err(UpdaterError::Tauri(error)));
    let updates = app.state::<Updates>();
    let closed = updates.closed_for_installer.load(Ordering::SeqCst);
    let quitting = updates.end_install();
    if let Err(error) = installed {
        let error = UpdateError::from(error);
        let message = install_message(&error, &app.package_info().version.to_string());
        if closed {
            show_message(&app, message.clone()).await;
        }
        fail(&app, &error, message);
        if !closed && !quitting {
            return update_view(&app);
        }
    }
    if quitting {
        app.exit(0);
    } else {
        app.request_restart();
    }
    update_view(&app)
}

async fn show_message(app: &AppHandle, message: String) {
    use tauri_plugin_dialog::DialogExt;

    let app = app.clone();
    let shown = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .message(message)
            .title("crewdeck")
            .blocking_show()
    })
    .await;
    if let Err(error) = shown {
        eprintln!("crewdeck: the update message could not be shown: {error}");
    }
}

fn check_message(error: &UpdateError) -> String {
    match error {
        UpdateError::Updater(UpdaterError::Reqwest(error)) if !error.is_decode() => {
            "crewdeck could not reach its releases on GitHub. Check the internet connection and try again."
        }
        UpdateError::Updater(UpdaterError::TargetNotFound(_)) => {
            "The newest release has no update for this kind of install."
        }
        UpdateError::OtherSource(_) => {
            "The update does not come from crewdeck's releases on GitHub, so crewdeck will not use it."
        }
        _ => "crewdeck found no usable update information in its releases on GitHub. Try again later.",
    }
    .to_owned()
}

fn download_message(error: &UpdateError, version: &str) -> String {
    let reason = match error {
        UpdateError::Updater(
            UpdaterError::Minisign(_)
            | UpdaterError::Base64(_)
            | UpdaterError::SignatureUtf8(_)
            | UpdaterError::SignedVersionMismatch { .. }
            | UpdaterError::MissingSignedVersion,
        ) => {
            "The downloaded update does not carry a valid crewdeck signature for this version, so it was not installed."
        }
        _ => {
            "The download did not finish, so nothing was installed. Check the internet connection and try again."
        }
    };
    format!("{reason} crewdeck {version} stays installed.")
}

fn install_message(error: &UpdateError, version: &str) -> String {
    let reason = match error {
        UpdateError::Updater(UpdaterError::PreviousAppNotRestored(path)) => {
            return format!(
                "The update could not be installed and crewdeck {version} could not be put back in its place. It is now at {}. Move it back, or install crewdeck again.",
                path.display()
            );
        }
        UpdateError::Updater(UpdaterError::Io(error)) => match error.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
                "There is not enough free disk space to install the update."
            }
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
                "crewdeck may not change the folder it is installed in, so the update could not be installed."
            }
            _ => "The update could not be installed.",
        },
        _ => "The update could not be installed.",
    };
    format!("{reason} crewdeck {version} stays installed.")
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri commands receive application handles by value"
)]
#[tauri::command(rename = "update_view")]
pub fn update_view_command(app: AppHandle) -> UpdateView {
    update_view(&app)
}

#[tauri::command(rename = "check_for_update")]
pub async fn check_for_update_command(app: AppHandle) -> Result<UpdateView, CommandError> {
    Ok(check_for_update(&app).await)
}

#[tauri::command(rename = "install_update")]
pub async fn install_update_command(app: AppHandle) -> Result<UpdateView, CommandError> {
    Ok(install_update(app).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn io(kind: ErrorKind) -> UpdateError {
        UpdateError::Updater(UpdaterError::Io(kind.into()))
    }

    #[test]
    fn only_installs_that_can_replace_themselves_get_updates() {
        let arch = std::env::consts::ARCH;
        for (bundle, in_app_image, in_app_bundle, target) in [
            (
                Some(BundleType::AppImage),
                true,
                false,
                Ok(format!("linux-{arch}-appimage")),
            ),
            (
                Some(BundleType::AppImage),
                false,
                false,
                Err(UpdateBlock::UnpackedAppImage),
            ),
            (
                Some(BundleType::Deb),
                false,
                false,
                Err(UpdateBlock::DebianPackage),
            ),
            (
                Some(BundleType::Nsis),
                false,
                false,
                Ok(format!("windows-{arch}-nsis")),
            ),
            (
                Some(BundleType::App),
                false,
                true,
                Ok(format!("darwin-{arch}-app")),
            ),
            (
                Some(BundleType::App),
                false,
                false,
                Err(UpdateBlock::NotInstalled),
            ),
            (None, false, false, Err(UpdateBlock::NotInstalled)),
        ] {
            assert_eq!(
                update_target(bundle.as_ref(), in_app_image, in_app_bundle),
                target
            );
        }
    }

    #[test]
    fn the_download_percent_needs_a_known_size() {
        for (received, total, percent) in [
            (0, Some(200), Some(0)),
            (99, Some(200), Some(49)),
            (200, Some(200), Some(100)),
            (300, Some(200), Some(100)),
            (10, None, None),
            (10, Some(0), None),
        ] {
            assert_eq!(percent_done(received, total), percent);
        }
    }

    #[test]
    fn a_full_disk_says_so_and_names_the_version_that_stays() {
        assert_eq!(
            install_message(&io(ErrorKind::StorageFull), "0.2.0"),
            "There is not enough free disk space to install the update. crewdeck 0.2.0 stays installed."
        );
    }

    #[test]
    fn a_read_only_folder_says_so() {
        for kind in [ErrorKind::PermissionDenied, ErrorKind::ReadOnlyFilesystem] {
            assert!(
                install_message(&io(kind), "0.2.0").starts_with("crewdeck may not change"),
                "{kind}"
            );
        }
    }

    #[test]
    fn a_quit_waits_until_the_update_is_in_place() {
        let updates = Updates::new(Err(UpdateBlock::NotInstalled), || {});
        assert!(updates.begin_install());
        assert!(!updates.begin_quit());
        assert!(updates.end_install());
        assert!(updates.begin_quit());
    }

    #[test]
    fn an_update_is_not_put_in_place_once_a_quit_began() {
        let updates = Updates::new(Err(UpdateBlock::NotInstalled), || {});
        assert!(updates.begin_quit());
        assert!(!updates.begin_install());
    }

    #[test]
    fn an_update_without_a_quit_ends_in_a_restart() {
        let updates = Updates::new(Err(UpdateBlock::NotInstalled), || {});
        assert!(updates.begin_install());
        assert!(!updates.end_install());
    }
}

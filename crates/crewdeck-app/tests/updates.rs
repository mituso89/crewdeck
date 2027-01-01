#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Waker};
use std::time::Duration;

use crewdeck_app::{
    Updates, app_context, check_for_update, download_update, start_update, update_view,
};
use crewdeck_types::{UpdateBlock, UpdateStep};
use serde_json::{Value, json};
use tauri::http::HeaderMap;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{App, Manager, WebviewUrl, WebviewWindowBuilder};

const TARGET: &str = "linux-x86_64-appimage";
const PACKAGE: &[u8] = include_bytes!("update_fixtures/package.bin");
const RELEASE_KEY: &str = include_str!("update_fixtures/release.pub");
const SIGNED: &str = include_str!("update_fixtures/signed-9.9.9.sig");
const SIGNED_AS_OLDER: &str = include_str!("update_fixtures/signed-0.0.9.sig");
const SIGNED_WITHOUT_VERSION: &str = include_str!("update_fixtures/signed-without-version.sig");
const SIGNED_BY_ANOTHER_KEY: &str = include_str!("update_fixtures/signed-by-another-key.sig");
const MANIFEST: &str = "/crewdeck/releases/latest/download/latest.json";
const DOWNLOAD: &str = "/crewdeck/releases/download/v9.9.9/crewdeck.AppImage";

#[derive(Clone, Copy, PartialEq)]
enum Package {
    Whole,
    CutOff,
    Changed,
    Missing,
}

struct Releases {
    address: String,
    asked: Arc<Mutex<Vec<String>>>,
}

fn answer(stream: &mut TcpStream, status: &str, promised: usize, body: &[u8]) {
    let head =
        format!("HTTP/1.1 {status}\r\nContent-Length: {promised}\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
}

fn asked_path(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut chunk = [0; 1024];
    while !request.windows(4).any(|part| part == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).unwrap();
        if read == 0 {
            break;
        }
        request.extend_from_slice(&chunk[..read]);
    }
    let request = String::from_utf8(request).unwrap();
    request.split(' ').nth(1).unwrap_or_default().to_owned()
}

impl Releases {
    fn serve(manifest: impl FnOnce(&str) -> Option<Value>, package: Package) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let manifest = manifest(&address).map(|manifest| manifest.to_string());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let path = asked_path(&mut stream);
                log.lock().unwrap().push(path.clone());
                match (path.as_str(), &manifest, package) {
                    (MANIFEST, Some(manifest), _) => {
                        answer(&mut stream, "200 OK", manifest.len(), manifest.as_bytes())
                    }
                    (DOWNLOAD, _, Package::Whole) => {
                        answer(&mut stream, "200 OK", PACKAGE.len(), PACKAGE);
                    }
                    (DOWNLOAD, _, Package::CutOff) => {
                        answer(&mut stream, "200 OK", PACKAGE.len(), &PACKAGE[..10]);
                    }
                    (DOWNLOAD, _, Package::Changed) => {
                        let changed = PACKAGE.to_ascii_uppercase();
                        answer(&mut stream, "200 OK", changed.len(), &changed);
                    }
                    _ => answer(&mut stream, "404 Not Found", 0, b""),
                }
            }
        });
        Self { address, asked }
    }

    fn release(version: &str, signature: &str, package: Package) -> Self {
        Self::serve(
            |address| {
                Some(manifest(
                    version,
                    signature,
                    &format!("{address}{DOWNLOAD}"),
                ))
            },
            package,
        )
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn hold_answers(&self) -> MutexGuard<'_, Vec<String>> {
        self.asked.lock().unwrap()
    }
}

fn manifest(version: &str, signature: &str, url: &str) -> Value {
    json!({
        "version": version,
        "platforms": { TARGET: { "url": url, "signature": signature } }
    })
}

fn app_on(address: &str, target: Result<String, UpdateBlock>) -> App<MockRuntime> {
    app_with(
        address,
        Updates::new(target, || {}).allow_plain_http_for_tests(),
    )
}

fn app_with(address: &str, updates: Updates) -> App<MockRuntime> {
    let mut context = mock_context(noop_assets());
    context.package_info_mut().version = "1.0.0".parse().unwrap();
    context.config_mut().plugins.0.insert(
        "updater".to_owned(),
        json!({
            "pubkey": RELEASE_KEY,
            "endpoints": [format!("{address}{MANIFEST}")],
            "requireSignedVersion": true,
            "dangerousInsecureTransportProtocol": true
        }),
    );
    let app = mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)
        .unwrap();
    app.manage(updates);
    app
}

fn app_for(releases: &Releases) -> App<MockRuntime> {
    app_on(&releases.address, Ok(TARGET.to_owned()))
}

async fn failure_after_download(releases: &Releases) -> String {
    let app = app_for(releases);
    let found = check_for_update(app.handle()).await;
    assert_eq!(
        found.step,
        UpdateStep::Available {
            version: "9.9.9".to_owned()
        }
    );
    assert!(download_update(app.handle()).await.is_none());
    failure(update_view(app.handle()).step)
}

fn failure(step: UpdateStep) -> String {
    match step {
        UpdateStep::Failed { message } => message,
        step => format!("did not fail: {step:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_signed_release_is_downloaded_only_when_asked() {
    let releases = Releases::release("9.9.9", SIGNED, Package::Whole);
    let app = app_for(&releases);
    assert_eq!(update_view(app.handle()).step, UpdateStep::Idle);
    assert!(releases.asked().is_empty());

    let found = check_for_update(app.handle()).await;
    assert_eq!(found.version, "1.0.0");
    assert_eq!(
        found.step,
        UpdateStep::Available {
            version: "9.9.9".to_owned()
        }
    );
    assert_eq!(releases.asked(), [MANIFEST]);

    let ready = download_update(app.handle()).await.unwrap();
    assert_eq!(ready.package(), PACKAGE);
    assert_eq!(releases.asked(), [MANIFEST, DOWNLOAD]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_downloaded_before_an_update_was_found() {
    let releases = Releases::release("9.9.9", SIGNED, Package::Whole);
    let app = app_for(&releases);
    assert!(download_update(app.handle()).await.is_none());
    assert!(releases.asked().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_or_an_older_release_is_not_an_update() {
    for version in ["1.0.0", "0.0.9"] {
        let releases = Releases::release(version, SIGNED_AS_OLDER, Package::Whole);
        let app = app_for(&releases);
        assert_eq!(
            check_for_update(app.handle()).await.step,
            UpdateStep::UpToDate,
            "{version}"
        );
        assert!(download_update(app.handle()).await.is_none());
        assert_eq!(releases.asked(), [MANIFEST]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_package_without_a_valid_signature_is_refused() {
    for (signature, package) in [
        (SIGNED_BY_ANOTHER_KEY, Package::Whole),
        (SIGNED, Package::Changed),
        (SIGNED_AS_OLDER, Package::Whole),
        (SIGNED_WITHOUT_VERSION, Package::Whole),
    ] {
        let releases = Releases::release("9.9.9", signature, package);
        assert_eq!(
            failure_after_download(&releases).await,
            "The downloaded update does not carry a valid crewdeck signature for this version, so it was not installed. crewdeck 1.0.0 stays installed."
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_off_or_missing_download_leaves_the_installed_version() {
    for package in [Package::CutOff, Package::Missing] {
        let releases = Releases::release("9.9.9", SIGNED, package);
        assert_eq!(
            failure_after_download(&releases).await,
            "The download did not finish, so nothing was installed. Check the internet connection and try again. crewdeck 1.0.0 stays installed."
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_works_again_after_a_failed_download() {
    let releases = Releases::release("9.9.9", SIGNED, Package::Missing);
    let app = app_for(&releases);
    check_for_update(app.handle()).await;
    assert!(download_update(app.handle()).await.is_none());
    assert_eq!(
        check_for_update(app.handle()).await.step,
        UpdateStep::Available {
            version: "9.9.9".to_owned()
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shipped_updater_never_asks_over_plain_http() {
    let releases = Releases::release("9.9.9", SIGNED, Package::Whole);
    let app = app_with(
        &releases.address,
        Updates::new(Ok(TARGET.to_owned()), || {}),
    );
    assert_eq!(
        failure(check_for_update(app.handle()).await.step),
        "crewdeck could not reach its releases on GitHub. Check the internet connection and try again."
    );
    assert!(releases.asked().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_without_update_information_says_so() {
    let releases = Releases::serve(|_| None, Package::Missing);
    let app = app_for(&releases);
    assert_eq!(
        failure(check_for_update(app.handle()).await.step),
        "crewdeck found no usable update information in its releases on GitHub. Try again later."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_connection_says_so() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port_holder = TcpStream::connect(server.local_addr().unwrap()).unwrap();
    let nobody_listens = port_holder.local_addr().unwrap();
    let app = app_on(&format!("http://{nobody_listens}"), Ok(TARGET.to_owned()));
    assert_eq!(
        failure(check_for_update(app.handle()).await.step),
        "crewdeck could not reach its releases on GitHub. Check the internet connection and try again."
    );
}

async fn step_after_start(app: &App<MockRuntime>, releases: &Releases) -> UpdateStep {
    {
        let _held = releases.hold_answers();
        assert_eq!(start_update(app.handle()).step, UpdateStep::Checking);
        assert_eq!(start_update(app.handle()).step, UpdateStep::Checking);
    }
    last_step(app).await
}

async fn last_step(app: &App<MockRuntime>) -> UpdateStep {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let step = update_view(app.handle()).step;
            if matches!(step, UpdateStep::UpToDate | UpdateStep::Failed { .. }) {
                return step;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_press_from_another_computer_looks_and_downloads_by_itself() {
    let releases = Releases::release("9.9.9", SIGNED_BY_ANOTHER_KEY, Package::Whole);
    let app = app_for(&releases);
    let step = step_after_start(&app, &releases).await;
    assert!(
        failure(step).contains("does not carry a valid crewdeck signature"),
        "the download was not checked"
    );
    assert_eq!(releases.asked(), [MANIFEST, DOWNLOAD]);

    let releases = Releases::release("1.0.0", SIGNED_AS_OLDER, Package::Whole);
    let app = app_for(&releases);
    assert_eq!(
        step_after_start(&app, &releases).await,
        UpdateStep::UpToDate
    );
    assert_eq!(releases.asked(), [MANIFEST]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_from_another_computer_during_a_check_goes_on_to_install_once() {
    let releases = Releases::release("9.9.9", SIGNED_BY_ANOTHER_KEY, Package::Whole);
    let app = app_for(&releases);
    {
        let mut check = std::pin::pin!(check_for_update(app.handle()));
        {
            let _held = releases.hold_answers();
            let begun = check.as_mut().poll(&mut Context::from_waker(Waker::noop()));
            assert!(begun.is_pending(), "the check ended at once: {begun:?}");
            assert_eq!(start_update(app.handle()).step, UpdateStep::Checking);
        }
        check.await;
    }
    assert!(failure(last_step(&app).await).contains("does not carry a valid crewdeck signature"));
    assert_eq!(releases.asked(), [MANIFEST, DOWNLOAD]);

    let found = check_for_update(app.handle()).await.step;
    assert!(matches!(found, UpdateStep::Available { .. }), "{found:?}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(update_view(app.handle()).step, found);
    assert_eq!(releases.asked(), [MANIFEST, DOWNLOAD, MANIFEST]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_install_that_cannot_update_itself_asks_nothing() {
    let releases = Releases::release("9.9.9", SIGNED, Package::Whole);
    let app = app_on(&releases.address, Err(UpdateBlock::DebianPackage));
    let view = check_for_update(app.handle()).await;
    assert_eq!(view.block, Some(UpdateBlock::DebianPackage));
    assert_eq!(view.step, UpdateStep::Idle);
    assert_eq!(start_update(app.handle()), view);
    assert!(releases.asked().is_empty());
}

#[test]
fn the_window_cannot_call_the_updater_plugin_itself() {
    let app = mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(app_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
        .build()
        .unwrap();
    let call = |command: &str| {
        let address = if cfg!(windows) {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        };
        get_ipc_response(
            &window,
            InvokeRequest {
                cmd: command.to_owned(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: address.parse().unwrap(),
                body: InvokeBody::default(),
                headers: HeaderMap::default(),
                invoke_key: INVOKE_KEY.to_owned(),
            },
        )
    };
    assert!(call("plugin:app|version").is_ok());
    for command in ["check", "download", "install", "download_and_install"] {
        let refusal = call(&format!("plugin:updater|{command}")).unwrap_err();
        assert!(
            refusal.to_string().contains("not allowed"),
            "{command}: {refusal}"
        );
    }
}

#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use crewdeck_app::{Notice, NoticeService, SystemNotices};
use zbus::zvariant::OwnedValue;

struct PrivateBus {
    daemon: Child,
    address: String,
}

impl PrivateBus {
    fn start() -> Self {
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nosyslog", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            daemon,
            address: address.trim().to_owned(),
        }
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Call {
    app: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    silent: bool,
}

struct TestService(Sender<Call>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl TestService {
    fn get_server_information(&self) -> (&str, &str, &str, &str) {
        ("test", "crewdeck", "1", "1.2")
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the notification specification fixes these arguments"
    )]
    fn notify(
        &self,
        app: String,
        _replaces: u32,
        _icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _timeout: i32,
    ) -> u32 {
        let silent = hints.into_iter().any(|(name, value)| {
            name == "suppress-sound" && bool::try_from(value).unwrap_or(false)
        });
        let _ = self.0.send(Call {
            app,
            summary,
            body,
            actions,
            silent,
        });
        1
    }
}

#[test]
fn a_notice_reaches_the_notification_service_of_the_bus() {
    let bus = PrivateBus::start();
    let (sender, calls) = channel();
    let _service = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .serve_at("/org/freedesktop/Notifications", TestService(sender))
        .unwrap()
        .name("org.freedesktop.Notifications")
        .unwrap()
        .build()
        .unwrap();
    let notices = SystemNotices::on_bus(bus.address.clone());

    notices.check().unwrap().unwrap();
    notices
        .show(&Notice {
            title: "HA-1: Run a shell command".to_owned(),
            body: "Permission needed".to_owned(),
        })
        .unwrap();

    assert_eq!(
        calls.recv_timeout(Duration::from_secs(10)).unwrap(),
        Call {
            app: "crewdeck".to_owned(),
            summary: "HA-1: Run a shell command".to_owned(),
            body: "Permission needed".to_owned(),
            actions: Vec::new(),
            silent: true,
        }
    );
}

#[test]
fn a_bus_without_a_notification_service_is_an_error() {
    let bus = PrivateBus::start();
    let notices = SystemNotices::on_bus(bus.address.clone());
    assert!(notices.check().unwrap().is_err());
}

#[test]
fn a_missing_bus_is_an_error() {
    let notices = SystemNotices::on_bus("unix:path=/nonexistent/crewdeck-bus".to_owned());
    assert!(notices.check().unwrap().is_err());
}

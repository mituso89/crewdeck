use super::{Notice, NoticeError, NoticeService};

#[cfg(not(any(target_os = "macos", windows)))]
pub use bus::SystemNotices;
#[cfg(any(target_os = "macos", windows))]
pub use native::SystemNotices;

#[cfg(not(any(target_os = "macos", windows)))]
mod bus {
    use std::collections::HashMap;
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    use zbus::blocking::Connection;
    use zbus::blocking::connection::Builder;
    use zbus::zvariant::{DynamicType, Value};

    use super::{Notice, NoticeError, NoticeService};

    const SERVICE: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";
    const CALL_TIMEOUT: Duration = Duration::from_secs(5);

    #[derive(Default)]
    pub struct SystemNotices {
        address: Option<String>,
        connection: Mutex<Option<Connection>>,
    }

    impl SystemNotices {
        #[must_use]
        pub fn on_bus(address: String) -> Self {
            Self {
                address: Some(address),
                connection: Mutex::default(),
            }
        }

        fn connect(&self) -> zbus::Result<Connection> {
            let builder = match &self.address {
                Some(address) => Builder::address(address.as_str())?,
                None => Builder::session()?,
            };
            builder.method_timeout(CALL_TIMEOUT).build()
        }

        fn send<B>(&self, body: &B) -> Result<(), NoticeError>
        where
            B: serde::Serialize + DynamicType,
        {
            let mut slot = self
                .connection
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let connection = match slot.take() {
                Some(connection) => connection,
                None => self
                    .connect()
                    .map_err(|error| NoticeError::no_service(&error))?,
            };
            call(&connection, "Notify", body).map_err(|error| NoticeError::no_service(&error))?;
            *slot = Some(connection);
            Ok(())
        }
    }

    fn call<B>(connection: &Connection, method: &str, body: &B) -> zbus::Result<()>
    where
        B: serde::Serialize + DynamicType,
    {
        connection
            .call_method(Some(SERVICE), PATH, Some(SERVICE), method, body)
            .map(drop)
    }

    impl NoticeService for SystemNotices {
        fn check(&self) -> Option<Result<(), NoticeError>> {
            Some(
                self.connect()
                    .and_then(|connection| call(&connection, "GetServerInformation", &()))
                    .map_err(|error| NoticeError::no_service(&error)),
            )
        }

        fn show(&self, notice: &Notice) -> Result<(), NoticeError> {
            let hints = HashMap::from([("suppress-sound", Value::from(true))]);
            self.send(&(
                "crewdeck",
                0_u32,
                "crewdeck",
                notice.title.as_str(),
                notice.body.as_str(),
                Vec::<&str>::new(),
                hints,
                -1_i32,
            ))
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
mod native {
    use super::{Notice, NoticeError, NoticeService};

    #[derive(Default)]
    pub struct SystemNotices;

    #[cfg(target_os = "macos")]
    fn send(notification: &mut notify_rust::Notification) -> Result<(), NoticeError> {
        let application = if tauri::is_dev() {
            "com.apple.Terminal"
        } else {
            crewdeck_core::APP_IDENTIFIER
        };
        let _ = notify_rust::set_application(application);
        notification
            .show()
            .map(drop)
            .map_err(|error| NoticeError::no_service(&error))
    }

    #[cfg(windows)]
    fn send(notification: &mut notify_rust::Notification) -> Result<(), NoticeError> {
        if is_installed() {
            notification.app_id(crewdeck_core::APP_IDENTIFIER);
        }
        notification
            .show()
            .map(drop)
            .map_err(|error| NoticeError::no_service(&error))
    }

    #[cfg(windows)]
    fn is_installed() -> bool {
        std::env::current_exe().is_ok_and(|exe| {
            !exe.ancestors()
                .skip(1)
                .take(3)
                .any(|dir| dir.file_name().is_some_and(|name| name == "target"))
        })
    }

    impl NoticeService for SystemNotices {
        fn check(&self) -> Option<Result<(), NoticeError>> {
            None
        }

        fn show(&self, notice: &Notice) -> Result<(), NoticeError> {
            send(
                notify_rust::Notification::new()
                    .summary(&notice.title)
                    .body(&notice.body),
            )
        }
    }
}

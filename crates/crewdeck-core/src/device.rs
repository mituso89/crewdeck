use std::fs::{self, File};
use std::io::{ErrorKind, Write};

use crewdeck_types::DeviceId;

use crate::{DataDirLock, Error};

const DEVICE_ID_FILE: &str = "device-id";
const NEW_DEVICE_ID_FILE: &str = "device-id.new";

impl DataDirLock {
    pub fn device_id(&self) -> Result<DeviceId, Error> {
        let path = self.dir.join(DEVICE_ID_FILE);
        let unreadable = |reason: String| Error::DeviceId {
            path: path.to_string_lossy().into_owned(),
            reason,
        };
        match fs::read_to_string(&path) {
            Ok(text) => text.parse().map_err(|error| unreadable(format!("{error}"))),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let id = DeviceId::new();
                let new = self.dir.join(NEW_DEVICE_ID_FILE);
                let mut file = File::create(&new)?;
                file.write_all(id.to_string().as_bytes())?;
                file.sync_all()?;
                drop(file);
                fs::rename(&new, &path)?;
                Ok(id)
            }
            Err(error) => Err(unreadable(error.to_string())),
        }
    }
}

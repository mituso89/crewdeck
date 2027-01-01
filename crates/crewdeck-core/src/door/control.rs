use std::fmt::Write as _;
use std::fs;
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};

use crewdeck_types::DeviceId;
use serde::{Deserialize, Serialize};

use crate::LinkVersion;

pub const CONTROL_FILE: &str = "cli-control.json";
const TOKEN_BYTES: usize = 32;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Control {
    pub url: String,
    pub token: String,
    pub device_id: DeviceId,
    #[serde(default)]
    pub running: LinkVersion,
}

pub(super) struct ControlFile(PathBuf);

impl ControlFile {
    pub(super) fn write(data_dir: &Path, control: &Control) -> Result<Self> {
        let temporary = temporary_path(data_dir);
        let bytes = serde_json::to_vec(control)?;
        {
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        let path = data_dir.join(CONTROL_FILE);
        fs::rename(&temporary, &path)?;
        Ok(Self(path))
    }
}

impl Drop for ControlFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn remove_old_control_files(data_dir: &Path) -> Result<()> {
    for path in [data_dir.join(CONTROL_FILE), temporary_path(data_dir)] {
        match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn new_token() -> Result<String> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(Error::other)?;
    let mut token = String::with_capacity(TOKEN_BYTES * 2);
    for byte in bytes {
        write!(&mut token, "{byte:02x}").map_err(Error::other)?;
    }
    Ok(token)
}

fn temporary_path(data_dir: &Path) -> PathBuf {
    data_dir.join(format!("{CONTROL_FILE}.tmp"))
}

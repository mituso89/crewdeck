use std::fs;
use std::path::{Path, PathBuf};

use crewdeck_store::{Result, Store, put_aside};
use crewdeck_types::TakenOver;

use super::{read_json, write_json};
use crate::DB_FILE;

const REPORT_FILE: &str = "taken-over.json";
const ASIDE_FOLDER: &str = "set-aside";

pub(super) fn report_file(data_dir: &Path) -> PathBuf {
    data_dir.join(REPORT_FILE)
}

pub fn open_store(path: &Path) -> Result<Store> {
    let data_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let Some(mut report) = read_json::<TakenOver>(&report_file(data_dir)) else {
        return Store::open(path);
    };
    if report.stopped {
        let folder = data_dir.join(ASIDE_FOLDER).join(report.number.to_string());
        fs::create_dir_all(&folder)?;
        if path.exists() {
            put_aside(path, &folder.join(DB_FILE))?;
        }
        report.stopped = false;
        report.folder = Some(folder.to_string_lossy().into_owned());
        write_json(&report_file(data_dir), &report)?;
    }
    Store::open_after_take_over(path, report.number)
}

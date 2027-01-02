use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crewdeck_store::{Result, Store, put_aside, record_has_moved_task};
use crewdeck_types::{TakenOver, TaskId};

use super::{read_json, write_json};
use crate::DB_FILE;

const REPORT_FILE: &str = "taken-over.json";
const ASIDE_FOLDER: &str = "set-aside";

pub(super) fn report_file(data_dir: &Path) -> PathBuf {
    data_dir.join(REPORT_FILE)
}

pub(super) fn set_aside_with_moved_task(
    data_dir: &Path,
    from: TaskId,
    commit: &str,
) -> io::Result<Option<i64>> {
    let folders = match fs::read_dir(data_dir.join(ASIDE_FOLDER)) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        folders => folders?,
    };
    for folder in folders {
        let folder = folder?;
        let Some(number) = folder
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        let record = folder.path().join(DB_FILE);
        if !record.try_exists()? {
            continue;
        }
        let may_have_it = record_has_moved_task(&record, from, commit).unwrap_or_else(|error| {
            eprintln!(
                "crewdeck: the record at {} could not be read: {error}",
                record.display()
            );
            true
        });
        if may_have_it {
            return Ok(Some(number));
        }
    }
    Ok(None)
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

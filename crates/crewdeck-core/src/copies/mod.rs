mod aside;
mod folder;
mod keep;
mod pages;
mod source;
mod taken;
mod wire;

pub use aside::open_store;
pub(crate) use folder::{CopyFolder, CopyList, KeptCommits, TakenFolder};
pub(crate) use keep::{ask_copy, copy_now};
pub use source::{CopySource, WorkHere};
pub(crate) use taken::{Taken, TakenParts, prepare_take_over};
pub(crate) use wire::WorkThere;
pub use wire::{CopyAnswer, CopyAsk};

use std::fs::{self, File};
use std::io::{Result, Write};
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

const PART_MAX_BYTES: u64 = 8 * 1024 * 1024;

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let new = path.with_extension("json.new");
    let mut file = File::create(&new)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(new, path)
}

#[must_use]
pub(crate) fn name_of_this_computer() -> String {
    sysinfo::System::host_name()
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "another computer".to_owned())
}

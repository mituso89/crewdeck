#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;

use crewdeck_core::{DB_FILE, DataDirLock, Error};
use crewdeck_store::Store;
use crewdeck_types::DeviceId;

async fn start(dir: &Path) -> Result<DeviceId, Error> {
    let lock = DataDirLock::acquire(dir).unwrap();
    let store = Store::open(dir.join(DB_FILE)).unwrap();
    let id = lock.device_id();
    store.close().await;
    id
}

#[tokio::test]
async fn two_starts_on_one_data_folder_give_the_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let first = start(dir.path()).await.unwrap();
    assert_eq!(start(dir.path()).await.unwrap(), first);
}

#[tokio::test]
async fn a_copied_database_does_not_carry_the_id() {
    let old = tempfile::tempdir().unwrap();
    let new = tempfile::tempdir().unwrap();
    let id = start(old.path()).await.unwrap();
    std::fs::copy(old.path().join(DB_FILE), new.path().join(DB_FILE)).unwrap();
    assert_ne!(start(new.path()).await.unwrap(), id);
}

#[tokio::test]
async fn a_file_that_holds_no_id_is_an_error_and_stays_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("device-id");
    for content in [&b""[..], b"0199", b"not an id", b"\xff\xfe"] {
        std::fs::write(&file, content).unwrap();
        assert!(
            matches!(start(dir.path()).await, Err(Error::DeviceId { .. })),
            "{content:?}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), content);
    }
}

#[tokio::test]
async fn a_first_start_that_was_cut_off_does_not_block_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("device-id.new"), "0199").unwrap();
    let id = start(dir.path()).await.unwrap();
    assert_eq!(start(dir.path()).await.unwrap(), id);
}

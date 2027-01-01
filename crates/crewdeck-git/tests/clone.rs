use std::fs;
use std::path::Path;

use crewdeck_git::{CloneAddress, Error};

#[tokio::test]
async fn a_clone_goes_only_into_a_free_folder_with_a_whole_path() {
    let dir = tempfile::tempdir().unwrap();
    let used = dir.path().join("used");
    fs::create_dir(&used).unwrap();
    fs::write(used.join("mine.txt"), "mine").unwrap();
    let address = CloneAddress::parse("ssh://code.invalid/acme/demo.git").unwrap();

    let error = address.clone_into(&used).await.unwrap_err();
    assert!(matches!(error, Error::CloneFolderUsed(_)), "{error}");
    assert_eq!(fs::read_to_string(used.join("mine.txt")).unwrap(), "mine");
    assert_eq!(fs::read_dir(&used).unwrap().count(), 1);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    let relative = address.clone_into(Path::new("copy")).await.unwrap_err();
    assert!(matches!(relative, Error::Invalid(_)), "{relative}");
}

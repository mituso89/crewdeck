use std::path::Path;
use std::process::Command;

pub(crate) fn write_script(path: &Path, body: &str) {
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg("printf '#!/bin/sh\\n%s\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"")
        .arg("write_script")
        .arg(path)
        .arg(body)
        .status()
        .expect("run the script writer");
    assert!(status.success(), "write {}: {status}", path.display());
}

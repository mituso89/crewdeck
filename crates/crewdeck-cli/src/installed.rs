use std::path::Path;

use crewdeck_core::{CliInstall, CliPackage};

use crate::service;

const DEBIAN_PROGRAM: &str = "/usr/bin/crewdeck-cli";
const DEBIAN_RECORD: &str = "/var/lib/dpkg/info/crewdeck.list";
const MAC_APP: &str = "crewdeck.app";

pub(crate) async fn cli_install(data_dir: &Path) -> CliInstall {
    let program = std::env::current_exe().and_then(|program| program.canonicalize());
    let (package, needs_admin) = program.map_or((CliPackage::Other, false), |program| {
        let home = dirs::home_dir();
        let is_debian = Path::new(DEBIAN_RECORD).exists();
        let package = package_of(&program, home.as_deref(), is_debian);
        let replaced = mac_app(&program).unwrap_or(&program);
        (package, !replaced.parent().is_some_and(can_be_changed))
    });
    CliInstall {
        package,
        needs_admin,
        runs_as_service: is_default(data_dir) && service::runs_with(data_dir).await,
    }
}

fn is_default(data_dir: &Path) -> bool {
    let default = crewdeck_core::default_data_dir().and_then(|folder| folder.canonicalize().ok());
    default.is_some_and(|default| {
        data_dir
            .canonicalize()
            .is_ok_and(|folder| folder == default)
    })
}

fn mac_app(program: &Path) -> Option<&Path> {
    program.ancestors().find(|folder| folder.ends_with(MAC_APP))
}

fn package_of(program: &Path, home: Option<&Path>, is_debian: bool) -> CliPackage {
    if cfg!(target_os = "macos") {
        mac_package(program, home)
    } else if !cfg!(target_os = "linux") {
        CliPackage::Other
    } else if is_debian && program == Path::new(DEBIAN_PROGRAM) {
        CliPackage::Debian
    } else if cfg!(target_arch = "x86_64") {
        CliPackage::LinuxX64
    } else if cfg!(target_arch = "aarch64") {
        CliPackage::LinuxArm64
    } else {
        CliPackage::Other
    }
}

fn mac_package(program: &Path, home: Option<&Path>) -> CliPackage {
    let Some(folder) = mac_app(program).and_then(Path::parent) else {
        return CliPackage::Other;
    };
    if folder == Path::new("/Applications") {
        CliPackage::MacApp
    } else if home.is_some_and(|home| folder == home.join("Applications")) {
        CliPackage::MacAppAtHome
    } else {
        CliPackage::Other
    }
}

#[cfg(unix)]
fn can_be_changed(folder: &Path) -> bool {
    rustix::fs::access(folder, rustix::fs::Access::WRITE_OK).is_ok()
}

#[cfg(not(unix))]
fn can_be_changed(_folder: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_usual_folders_of_a_mac_app_count() {
        let home = Path::new("/Users/me");
        for (program, package) in [
            (
                "/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli",
                CliPackage::MacApp,
            ),
            (
                "/Users/me/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli",
                CliPackage::MacAppAtHome,
            ),
            (
                "/Volumes/crewdeck/crewdeck.app/Contents/MacOS/crewdeck-cli",
                CliPackage::Other,
            ),
            ("/usr/local/bin/crewdeck-cli", CliPackage::Other),
        ] {
            assert_eq!(
                mac_package(Path::new(program), Some(home)),
                package,
                "{program}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_program_of_the_debian_package_is_told_from_one_put_there_by_hand() {
        let program = Path::new(DEBIAN_PROGRAM);
        assert_eq!(package_of(program, None, true), CliPackage::Debian);
        assert_ne!(package_of(program, None, false), CliPackage::Debian);
        let other = Path::new("/usr/local/bin/crewdeck-cli");
        assert_ne!(package_of(other, None, true), CliPackage::Debian);
    }
}

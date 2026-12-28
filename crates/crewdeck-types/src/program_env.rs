use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

const APP_IMAGE_FOLDER_VAR: &str = "APPDIR";
const CLEANED_VARS: [&str; 2] = ["LD_LIBRARY_PATH", "PYTHONHOME"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvChange {
    pub name: &'static str,
    pub own_value: Option<OsString>,
}

#[must_use]
pub fn program_env() -> &'static [EnvChange] {
    static CHANGES: LazyLock<Vec<EnvChange>> = LazyLock::new(read_changes);
    &CHANGES
}

pub fn clean_program_env(command: &mut Command) {
    apply(program_env(), command);
}

fn apply(changes: &[EnvChange], command: &mut Command) {
    for change in changes {
        match &change.own_value {
            Some(value) => command.env(change.name, value),
            None => command.env_remove(change.name),
        };
    }
}

fn read_changes() -> Vec<EnvChange> {
    let (Some(folder), Ok(program)) = (
        std::env::var_os(APP_IMAGE_FOLDER_VAR).map(PathBuf::from),
        std::env::current_exe(),
    ) else {
        return Vec::new();
    };
    let folders = [folder.canonicalize().ok(), Some(folder)]
        .into_iter()
        .flatten()
        .filter(|folder| folder.is_absolute() && folder.parent().is_some())
        .collect::<Vec<_>>();
    changes(&folders, &program, |name| std::env::var_os(name))
}

fn changes(
    folders: &[PathBuf],
    program: &Path,
    value: impl Fn(&str) -> Option<OsString>,
) -> Vec<EnvChange> {
    if !is_inside(folders, program) {
        return Vec::new();
    }
    CLEANED_VARS
        .into_iter()
        .filter_map(|name| {
            own_value(folders, &value(name)?).map(|own_value| EnvChange { name, own_value })
        })
        .collect()
}

fn is_inside(folders: &[PathBuf], path: &Path) -> bool {
    folders.iter().any(|folder| path.starts_with(folder))
}

fn own_value(folders: &[PathBuf], value: &OsStr) -> Option<Option<OsString>> {
    let (app_image, own): (Vec<_>, Vec<_>) =
        std::env::split_paths(value).partition(|entry| is_inside(folders, entry));
    if app_image.is_empty() {
        return None;
    }
    if own.iter().all(|entry| entry.as_os_str().is_empty()) {
        return Some(None);
    }
    std::env::join_paths(own).ok().map(Some)
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{EnvChange, apply, changes};

    const FOLDER: &str = "/tmp/.mount_crewdeAbC123";
    const LIBRARIES: &str =
        "/tmp/.mount_crewdeAbC123/usr/lib/:/tmp/.mount_crewdeAbC123/usr/lib/x86_64-linux-gnu/";
    const PROGRAM: &str = "/tmp/.mount_crewdeAbC123/usr/bin/crewdeck";

    fn library_path_change(value: &str) -> Vec<EnvChange> {
        changes(&[PathBuf::from(FOLDER)], Path::new(PROGRAM), |name| {
            (name == "LD_LIBRARY_PATH").then(|| value.into())
        })
    }

    fn change(name: &'static str, own_value: Option<&str>) -> EnvChange {
        EnvChange {
            name,
            own_value: own_value.map(Into::into),
        }
    }

    #[test]
    fn a_library_path_with_only_app_image_folders_is_removed() {
        for value in [LIBRARIES.to_owned(), format!("{LIBRARIES}:")] {
            assert_eq!(
                library_path_change(&value),
                [change("LD_LIBRARY_PATH", None)]
            );
        }
    }

    #[test]
    fn the_users_own_folders_stay_in_their_order() {
        assert_eq!(
            library_path_change(&format!("/opt/first:{LIBRARIES}:/opt/a b/lib/")),
            [change("LD_LIBRARY_PATH", Some("/opt/first:/opt/a b/lib/"))]
        );
    }

    #[test]
    fn a_folder_that_only_begins_like_the_app_image_is_kept() {
        assert_eq!(
            library_path_change(&format!("{LIBRARIES}:{FOLDER}4/lib")),
            [change(
                "LD_LIBRARY_PATH",
                Some("/tmp/.mount_crewdeAbC1234/lib")
            )]
        );
    }

    #[test]
    fn a_library_path_without_app_image_folders_is_left_alone() {
        for value in ["", "/opt/own", ":/opt/own:"] {
            assert_eq!(library_path_change(value), []);
        }
    }

    #[test]
    fn the_python_home_of_the_app_image_is_removed() {
        let found = changes(&[PathBuf::from(FOLDER)], Path::new(PROGRAM), |name| {
            (name == "PYTHONHOME").then(|| format!("{FOLDER}/usr/").into())
        });
        assert_eq!(found, [change("PYTHONHOME", None)]);
    }

    #[test]
    fn nothing_changes_for_a_program_outside_an_app_image() {
        let value = |_: &str| Some(LIBRARIES.into());
        let folders = [PathBuf::from(FOLDER)];
        assert_eq!(changes(&folders, Path::new("/usr/bin/crewdeck"), value), []);
        assert_eq!(changes(&[], Path::new(PROGRAM), value), []);
    }

    #[test]
    fn a_command_gets_the_users_own_values() {
        let mut command = Command::new("program");
        apply(
            &[
                change("PYTHONHOME", None),
                change("LD_LIBRARY_PATH", Some("/opt/own")),
            ],
            &mut command,
        );
        assert_eq!(
            command.get_envs().collect::<Vec<_>>(),
            [
                (OsStr::new("LD_LIBRARY_PATH"), Some(OsStr::new("/opt/own"))),
                (OsStr::new("PYTHONHOME"), None),
            ]
        );
    }
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_core::{SecretStore, inside_wsl, system_secret_store};
use crewdeck_types::{SecretText, ServiceKeyId, keys_stay_in_memory};

fn secret(value: &str) -> SecretText {
    SecretText::new(value.to_owned())
}

fn assert_keeps_replaces_and_deletes(store: &dyn SecretStore) {
    let entry = format!("test-{}", ServiceKeyId::new());
    assert_eq!(store.read(&entry).unwrap(), None);
    let longest = "k".repeat(crewdeck_core::SERVICE_KEY_MAX_CHARS);
    for value in ["first $(whoami) \"q\" 'a' `b` Ünï", longest.as_str()] {
        store.save(&entry, &secret(value)).unwrap();
        assert_eq!(store.read(&entry).unwrap(), Some(secret(value)));
    }
    store.delete(&entry).unwrap();
    assert_eq!(store.read(&entry).unwrap(), None);
    store.delete(&entry).unwrap();
}

#[test]
#[ignore = "writes to the real key store of this computer; run it by name"]
fn the_key_store_of_this_computer_keeps_replaces_and_deletes_a_value() {
    assert!(
        !keys_stay_in_memory(),
        "CREWDECK_TEST_KEYS_IN_MEMORY is set, so this would not test the key store"
    );
    assert_keeps_replaces_and_deletes(system_secret_store(inside_wsl()).as_ref());
}

#[cfg(target_os = "linux")]
#[path = "support/key_store_trap.rs"]
mod key_store_trap;

#[cfg(target_os = "linux")]
mod keys_in_memory {
    use super::key_store_trap::{assert_runs_alone, run_alone};
    use super::*;

    const KEEPS_A_VALUE: &str = "keys_in_memory::a_store_keeps_a_value";

    #[test]
    #[ignore = "started by the other tests of this module, in a process of its own"]
    fn a_store_keeps_a_value() {
        assert_runs_alone();
        assert_keeps_replaces_and_deletes(system_secret_store(false).as_ref());
    }

    #[test]
    fn a_store_in_memory_keeps_a_value_and_never_asks_the_key_store() {
        let outcome = run_alone(KEEPS_A_VALUE, true);
        assert!(outcome.passed, "{}", outcome.output);
        assert!(!outcome.key_store_was_asked, "{}", outcome.output);
    }

    #[test]
    fn a_store_without_the_variable_asks_the_key_store() {
        let outcome = run_alone(KEEPS_A_VALUE, false);
        assert!(!outcome.passed, "{}", outcome.output);
        assert!(outcome.key_store_was_asked, "{}", outcome.output);
    }
}

#[cfg(target_os = "linux")]
mod windows_from_wsl {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use crewdeck_core::{WindowsError, WindowsProgram, WindowsSecretStore};

    use super::*;

    const PATIENT: Duration = Duration::from_secs(20);
    const CREDENTIAL_MANAGER: &str = r#"
        read -r action
        read -r target
        IFS= read -r value
        case "$action" in
            save) printf %s "$value" > "$1/$target" ;;
            read) [ -f "$1/$target" ] || exit 44; cat "$1/$target" ;;
            delete) [ -f "$1/$target" ] || exit 44; rm "$1/$target" ;;
        esac
    "#;

    fn windows_with(script: &'static str, dir: &Path, limit: Duration) -> WindowsSecretStore {
        let dir = dir.to_string_lossy().into_owned();
        WindowsSecretStore::with_program(limit, move || {
            Ok(WindowsProgram {
                path: PathBuf::from("/bin/sh"),
                args: ["-c", script, "sh", &dir].map(str::to_owned).to_vec(),
            })
        })
    }

    fn refusal(store: &WindowsSecretStore) -> String {
        let error = store.save("entry", &secret("top-secret")).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("top-secret"));
        error.to_string()
    }

    #[test]
    fn values_make_the_round_trip_through_standard_input_and_output() {
        let dir = tempfile::tempdir().unwrap();
        assert_keeps_replaces_and_deletes(&windows_with(CREDENTIAL_MANAGER, dir.path(), PATIENT));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_refusal_carries_the_windows_error_number() {
        let dir = tempfile::tempdir().unwrap();
        let store = windows_with("cat > /dev/null; printf 1312; exit 43", dir.path(), PATIENT);
        assert_eq!(
            refusal(&store),
            "Windows Credential Manager refused with error 1312"
        );
    }

    #[test]
    fn an_unreadable_answer_is_an_error_and_not_a_value() {
        let dir = tempfile::tempdir().unwrap();
        let store = windows_with("cat > /dev/null; printf '%%%%'", dir.path(), PATIENT);
        assert!(store.read("entry").is_err());
    }

    #[test]
    fn a_windows_program_that_cannot_start_says_why() {
        for (error, reason) in [
            (
                (|| Err(WindowsError::InteropOff)) as fn() -> Result<WindowsProgram, WindowsError>,
                "WSL is set not to start Windows programs",
            ),
            (
                || Err(WindowsError::DriveMissing),
                "no mounted Windows drive holds Windows PowerShell",
            ),
        ] {
            assert_eq!(
                refusal(&WindowsSecretStore::with_program(PATIENT, error)),
                reason
            );
        }
    }

    #[test]
    fn a_windows_program_that_hangs_is_given_up_on() {
        let dir = tempfile::tempdir().unwrap();
        let store = windows_with("exec sleep 60", dir.path(), Duration::from_millis(300));
        let started = Instant::now();
        assert_eq!(refusal(&store), "Windows did not answer within 300ms");
        assert!(started.elapsed() < PATIENT);
    }
}

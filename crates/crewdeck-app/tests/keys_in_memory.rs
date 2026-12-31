#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_app::AppState;
use crewdeck_types::SecretText;

#[path = "../../crewdeck-core/tests/support/key_store_trap.rs"]
mod key_store_trap;

use key_store_trap::{assert_runs_alone, run_alone};

#[test]
#[ignore = "started by the other tests of this file, in a process of its own"]
fn an_app_keeps_a_value() {
    assert_runs_alone();
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open(&dir.path().join("crewdeck.db")).unwrap();
    let value = SecretText::new("made-up".to_owned());
    state.core.secrets.save("test-entry", &value).unwrap();
    assert_eq!(state.core.secrets.read("test-entry").unwrap(), Some(value));
}

#[test]
fn an_app_that_keeps_keys_in_memory_keeps_a_value_and_never_asks_the_key_store() {
    let outcome = run_alone("an_app_keeps_a_value", true);
    assert!(outcome.passed, "{}", outcome.output);
    assert!(!outcome.key_store_was_asked, "{}", outcome.output);
}

#[test]
fn an_app_without_the_variable_asks_the_key_store() {
    let outcome = run_alone("an_app_keeps_a_value", false);
    assert!(!outcome.passed, "{}", outcome.output);
    assert!(outcome.key_store_was_asked, "{}", outcome.output);
}

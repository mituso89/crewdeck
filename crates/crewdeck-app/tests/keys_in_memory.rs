#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_app::{AppState, settings};

#[path = "../../crewdeck-core/tests/support/key_store_trap.rs"]
mod key_store_trap;

use key_store_trap::{assert_runs_alone, run_alone};

#[tokio::test]
#[ignore = "started by the other tests of this file, in a process of its own"]
async fn settings_say_that_keys_are_in_memory() {
    assert_runs_alone();
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open(&dir.path().join("crewdeck.db")).unwrap();
    assert!(settings(&state).await.unwrap().keys_in_memory);
}

#[test]
fn an_app_that_keeps_keys_in_memory_says_so_and_never_asks_the_key_store() {
    let outcome = run_alone("settings_say_that_keys_are_in_memory", true);
    assert!(outcome.passed, "{}", outcome.output);
    assert!(!outcome.key_store_was_asked, "{}", outcome.output);
}

#[test]
fn an_app_without_the_variable_asks_the_key_store() {
    let outcome = run_alone("settings_say_that_keys_are_in_memory", false);
    assert!(!outcome.passed, "{}", outcome.output);
    assert!(outcome.key_store_was_asked, "{}", outcome.output);
}

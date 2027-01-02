#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use support::Upgraded;

const V0_7_STEPS: usize = 41;
const ROWS: &str = "
    INSERT INTO projects (id, name, repo_path, created_at_ms)
    VALUES ('harbor', 'harbor', '/repos/harbor', 1);
    INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms)
    VALUES ('task', 'harbor', 'work', 'brief', 'waiting', 1, 1, 1);
    INSERT INTO cards (id, task_id, title, body_html, kind, options, created_at_ms)
    VALUES ('card', 'task', 'Ask', '<p>Ask</p>', 'decision', '[]', 1);
    INSERT INTO timers (id, recipient_kind, wake_at_ms, payload, created_at_ms)
    VALUES ('timer', 'assistant', 5, 'look again', 1);
    INSERT INTO ticket_settings (project_id, organization, azure_project, send_comments)
    VALUES ('harbor', 'dev.azure.com/example', 'Harbor', 1);
    UPDATE app_settings SET stay_awake = 0;
";

const PHONE: &str = "INSERT INTO phones
    (device_id, name, device_key, approval_key, rights, joined_at_ms, last_seen_at_ms)";
const PUSH_KEY: &str = "INSERT INTO push_keys
    (push_service, account, apple_key_id, key_service, key_name, created_at_ms)";
const PUSH_TARGET: &str = "INSERT INTO phone_push_targets
    (device_id, push_service, token, apple_sandbox, encryption_key, updated_at_ms)";
const NOTIFICATION: &str =
    "INSERT INTO phone_notifications (device_id, card_id, task_id, sent_at_ms)";
const REPORT: &str = "INSERT INTO task_reports (task_id, body_html, created_at_ms)";
const COMMENT: &str = "INSERT INTO handed_over_comments
    (task_id, pull_request_url, comment_id, handed_over_at_ms)";
const REMINDER: &str = "INSERT INTO reminders (id, project_id, text, created_at_ms)";
const REMINDER_TIMER: &str = "INSERT INTO timers
    (id, recipient_kind, wake_at_ms, payload, created_at_ms, schedule_id, reminder_id)";
const SHOWN_TICKET: &str = "INSERT INTO shown_tickets
    (project_id, organization, azure_project, ticket, card_id, shown_at_ms)";

fn upgraded() -> Upgraded {
    Upgraded::from(V0_7_STEPS, ROWS)
}

fn with_phone() -> Upgraded {
    let upgraded = upgraded();
    upgraded.takes(PHONE, "'phone', 'My phone', 'key', 'face-key', 'act', 1, 1");
    upgraded
}

fn run(upgraded: &Upgraded, change: &str) {
    let changed = upgraded
        .raw
        .execute(change, [])
        .unwrap_or_else(|error| panic!("{change}: {error}"));
    assert_eq!(changed, 1, "{change}");
}

fn refuses_change(upgraded: &Upgraded, change: &str) {
    assert!(upgraded.raw.execute(change, []).is_err(), "{change}");
}

fn number(upgraded: &Upgraded, query: &str) -> i64 {
    upgraded.raw.query_row(query, [], |row| row.get(0)).unwrap()
}

#[test]
fn a_v0_7_database_keeps_its_rows_and_gets_empty_tables() {
    let upgraded = upgraded();
    for table in ["projects", "tasks", "cards", "timers", "ticket_settings"] {
        assert_eq!(upgraded.count(table), 1, "{table}");
    }
    let reader = upgraded.store.reader().unwrap();
    assert!(!reader.settings().unwrap().stay_awake);
    for table in [
        "phones",
        "removed_phones",
        "push_keys",
        "phone_push_targets",
        "phone_notifications",
        "task_reports",
        "handed_over_comments",
        "reminders",
        "shown_tickets",
    ] {
        assert_eq!(upgraded.count(table), 0, "{table}");
    }
}

#[test]
fn nothing_new_is_switched_on_by_the_upgrade() {
    let upgraded = upgraded();
    for (query, wanted) in [
        ("SELECT merge_by_itself FROM projects", 0),
        ("SELECT show_new_tickets FROM ticket_settings", 0),
        ("SELECT hide_titles_on_phones FROM app_settings", 0),
        ("SELECT crewmate_limit FROM app_settings", 4),
        ("SELECT memory_floor_mb FROM app_settings", 2048),
    ] {
        assert_eq!(number(&upgraded, query), wanted, "{query}");
    }
}

#[test]
fn a_phone_has_a_name_rights_and_keys_of_its_own() {
    let upgraded = with_phone();
    upgraded.takes(
        PHONE,
        "'looker', 'Old phone', 'other-key', NULL, 'look', 1, 1",
    );
    for values in [
        "'phone', 'Again', 'new-key', NULL, 'act', 1, 1",
        "'new', '', 'new-key', NULL, 'act', 1, 1",
        "'new', 'New', '', NULL, 'act', 1, 1",
        "'new', 'New', 'key', NULL, 'act', 1, 1",
        "'new', 'New', 'new-key', '', 'act', 1, 1",
        "'new', 'New', 'new-key', 'face-key', 'act', 1, 1",
        "'new', 'New', 'new-key', NULL, 'all', 1, 1",
    ] {
        upgraded.refuses(PHONE, values);
    }
}

#[test]
fn the_key_that_approves_is_never_the_key_that_signs_every_request() {
    let upgraded = upgraded();
    upgraded.refuses(PHONE, "'phone', 'My phone', 'key', 'key', 'act', 1, 1");
}

#[test]
fn a_removed_phone_takes_its_notifications_along_and_can_be_remembered() {
    let upgraded = with_phone();
    upgraded.takes(
        PUSH_TARGET,
        "'phone', 'apple', 'token', 1, 'message-key', 1",
    );
    upgraded.takes(NOTIFICATION, "'phone', 'card', NULL, 2");
    run(&upgraded, "DELETE FROM phones WHERE device_id = 'phone'");
    assert_eq!(upgraded.count("phone_push_targets"), 0);
    assert_eq!(upgraded.count("phone_notifications"), 0);
    upgraded.takes(
        "INSERT INTO removed_phones (device_id, removed_at_ms)",
        "'phone', 3",
    );
}

#[test]
fn a_sending_key_is_only_named_in_the_database() {
    let upgraded = upgraded();
    upgraded.takes(PUSH_KEY, "'apple', 'TEAM', 'KEY', 'Apple', 'phones', 1");
    upgraded.takes(PUSH_KEY, "'google', 'demo', NULL, 'Google', 'phones', 1");
    for values in [
        "'web', 'demo', NULL, 'Web', 'phones', 1",
        "'apple', 'OTHER', 'KEY', 'Apple', 'phones', 1",
    ] {
        upgraded.refuses(PUSH_KEY, values);
    }
    run(
        &upgraded,
        "DELETE FROM push_keys WHERE push_service = 'apple'",
    );
    run(
        &upgraded,
        "DELETE FROM push_keys WHERE push_service = 'google'",
    );
    for values in [
        "'apple', 'TEAM', NULL, 'Apple', 'phones', 1",
        "'apple', 'TEAM', '', 'Apple', 'phones', 1",
        "'google', 'demo', 'KEY', 'Google', 'phones', 1",
        "'google', '', NULL, 'Google', 'phones', 1",
        "'google', 'demo', NULL, '', 'phones', 1",
        "'google', 'demo', NULL, 'Google', '', 1",
    ] {
        upgraded.refuses(PUSH_KEY, values);
    }
    let columns: String = upgraded
        .raw
        .query_row(
            "SELECT group_concat(name) FROM pragma_table_info('push_keys')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        columns,
        "push_service,account,apple_key_id,key_service,key_name,created_at_ms"
    );
}

#[test]
fn a_phone_has_one_push_target_at_apple_or_google() {
    let upgraded = with_phone();
    upgraded.takes(PHONE, "'second', 'Second', 'second-key', NULL, 'act', 1, 1");
    for values in [
        "'unknown', 'apple', 'token', 0, NULL, 1",
        "'phone', 'web', 'token', 0, NULL, 1",
        "'phone', 'apple', '', 0, NULL, 1",
        "'phone', 'apple', 'token', 0, '', 1",
        "'phone', 'google', 'token', 1, NULL, 1",
    ] {
        upgraded.refuses(PUSH_TARGET, values);
    }
    upgraded.takes(PUSH_TARGET, "'phone', 'apple', 'token', 1, NULL, 1");
    upgraded.refuses(PUSH_TARGET, "'phone', 'google', 'other', 0, NULL, 1");
    upgraded.refuses(PUSH_TARGET, "'second', 'apple', 'token', 0, NULL, 1");
    upgraded.takes(PUSH_TARGET, "'second', 'google', 'other', 0, NULL, 1");
    run(
        &upgraded,
        "UPDATE phone_push_targets SET last_shown_at_ms = 5 WHERE device_id = 'phone'",
    );
}

#[test]
fn a_phone_hears_once_about_each_card_and_each_ended_task() {
    let upgraded = with_phone();
    upgraded.takes(PHONE, "'second', 'Second', 'second-key', NULL, 'act', 1, 1");
    upgraded.takes(NOTIFICATION, "'phone', 'card', NULL, 1");
    upgraded.takes(NOTIFICATION, "'phone', NULL, 'task', 1");
    upgraded.takes(NOTIFICATION, "'second', 'card', NULL, 1");
    for values in [
        "'phone', 'card', NULL, 2",
        "'phone', NULL, 'task', 2",
        "'second', 'card', 'task', 2",
        "'second', NULL, NULL, 2",
        "'second', NULL, 'unknown', 2",
        "'unknown', 'card', NULL, 2",
    ] {
        upgraded.refuses(NOTIFICATION, values);
    }
}

#[test]
fn at_least_one_crewmate_may_work_and_the_memory_floor_can_be_zero() {
    let upgraded = upgraded();
    for change in [
        "UPDATE app_settings SET crewmate_limit = 0",
        "UPDATE app_settings SET memory_floor_mb = -1",
        "UPDATE projects SET merge_by_itself = 2",
        "UPDATE ticket_settings SET show_new_tickets = 2",
        "UPDATE app_settings SET hide_titles_on_phones = 2",
    ] {
        refuses_change(&upgraded, change);
    }
    run(
        &upgraded,
        "UPDATE app_settings SET crewmate_limit = 1, memory_floor_mb = 0",
    );
}

#[tokio::test]
async fn a_project_that_comes_back_does_not_merge_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let store = crewdeck_store::Store::open(&path).unwrap();
    let writer = store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    let raw = rusqlite::Connection::open(&path).unwrap();
    let is_on = || -> bool {
        raw.query_row("SELECT merge_by_itself FROM projects", [], |row| row.get(0))
            .unwrap()
    };
    raw.execute("UPDATE projects SET merge_by_itself = 1", [])
        .unwrap();
    assert!(is_on());

    writer.remove_project(project.id).await.unwrap();
    let again = writer.create_project("demo", "/repos/demo").await.unwrap();
    assert_eq!(again.id, project.id);
    assert!(!is_on());
    store.close().await;
}

#[test]
fn a_task_keeps_one_report_and_each_comment_is_handed_over_once() {
    let upgraded = upgraded();
    upgraded.refuses(REPORT, "'task', '', 1");
    upgraded.refuses(REPORT, "'unknown', '<p>Found it</p>', 1");
    upgraded.takes(REPORT, "'task', '<p>Found it</p>', 1");
    upgraded.refuses(REPORT, "'task', '<p>More</p>', 2");

    upgraded.takes(COMMENT, "'task', 'u/1', 'review/7', 1");
    upgraded.takes(COMMENT, "'task', 'u/1', 'review/8', 1");
    upgraded.takes(COMMENT, "'task', 'u/2', 'review/7', 1");
    for values in [
        "'task', 'u/1', 'review/7', 2",
        "'task', '', 'review/9', 1",
        "'task', 'u/1', '', 1",
        "'unknown', 'u/1', 'review/9', 1",
    ] {
        upgraded.refuses(COMMENT, values);
    }
}

#[test]
fn a_reminder_has_one_timer_that_goes_with_it() {
    let upgraded = upgraded();
    upgraded
        .raw
        .execute_batch(
            "INSERT INTO schedules (id, project_id, name, text, rule, created_at_ms)
             VALUES ('schedule', 'harbor', 'Morning', 'check', '{}', 1);",
        )
        .unwrap();
    upgraded.refuses(REMINDER, "'friday', 'harbor', '', 1");
    upgraded.refuses(REMINDER, "'friday', 'unknown', 'call them', 1");
    upgraded.takes(REMINDER, "'friday', 'harbor', 'call them', 1");
    for values in [
        "'a', 'assistant', 5, '', 1, NULL, 'unknown'",
        "'a', 'assistant', 5, '', 1, 'schedule', 'friday'",
    ] {
        upgraded.refuses(REMINDER_TIMER, values);
    }
    upgraded.takes(REMINDER_TIMER, "'a', 'assistant', 5, '', 1, NULL, 'friday'");
    upgraded.refuses(REMINDER_TIMER, "'b', 'assistant', 6, '', 1, NULL, 'friday'");
    upgraded.takes(
        REMINDER_TIMER,
        "'b', 'assistant', 6, '', 1, 'schedule', NULL",
    );

    run(&upgraded, "DELETE FROM reminders WHERE id = 'friday'");
    assert_eq!(
        number(&upgraded, "SELECT count(*) FROM timers WHERE id = 'a'"),
        0
    );
    assert_eq!(upgraded.count("timers"), 2);
}

#[test]
fn a_ticket_is_shown_once_in_each_project_with_or_without_a_card() {
    let upgraded = upgraded();
    let place = "'harbor', 'dev.azure.com/example', 'Harbor'";
    upgraded.takes(SHOWN_TICKET, &format!("{place}, 4312, 'card', 1"));
    upgraded.takes(SHOWN_TICKET, &format!("{place}, 4313, NULL, 1"));
    upgraded.takes(SHOWN_TICKET, &format!("{place}, 4314, NULL, 1"));
    for values in [
        format!("{place}, 4312, NULL, 2"),
        format!("{place}, 4315, 'card', 2"),
        format!("{place}, 0, NULL, 2"),
        "'unknown', 'dev.azure.com/example', 'Harbor', 4315, NULL, 2".to_owned(),
        "'harbor', '', 'Harbor', 4315, NULL, 2".to_owned(),
        "'harbor', 'dev.azure.com/example', '', 4315, NULL, 2".to_owned(),
    ] {
        upgraded.refuses(SHOWN_TICKET, &values);
    }
}

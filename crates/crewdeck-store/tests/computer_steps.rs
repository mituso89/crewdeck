#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use support::Upgraded;

const V0_6_STEPS: usize = 36;
const ROWS: &str = "
    INSERT INTO projects (id, name, repo_path, created_at_ms)
    VALUES ('harbor', 'harbor', '/repos/harbor', 1);
    INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms)
    VALUES ('task', 'harbor', 'work', 'brief', 'waiting', 1, 1, 1);
    INSERT INTO cards (id, task_id, title, body_html, kind, options, created_at_ms)
    VALUES ('card', 'task', 'Ask', '<p>Ask</p>', 'decision', '[]', 1);
    UPDATE app_settings SET stay_awake = 0;
";

const COMPUTER: &str =
    "INSERT INTO computers (id, name, address, last_view, last_view_at_ms, created_at_ms)";
const REQUEST: &str =
    "INSERT INTO handled_requests (device_id, request_id, started_at_ms, done_at_ms)";
const MESSAGE: &str = "INSERT INTO waiting_messages
    (request_id, computer_id, project_id, text, created_at_ms)";
const FILE: &str = "INSERT INTO waiting_message_files (request_id, position, name, content)";
const HOLDER: &str =
    "INSERT INTO copy_holders (device_id, name, copied_at_ms, take_over_number, created_at_ms)";
const KEPT: &str =
    "INSERT INTO kept_copies (computer_id, copied_at_ms, take_over_number, created_at_ms)";
const SECOND_TARGET: &str = "INSERT INTO second_targets
    (project_id, branch, first_draft, first_label, first_assignee)";
const PULL_REQUEST: &str = "INSERT INTO task_pull_requests
    (id, task_id, target, branch, head, task_head, draft, url, state, tester_card_id,
     created_at_ms, ended_at_ms)";
const TASK_TICKET: &str = "INSERT INTO task_tickets
    (task_id, organization, azure_project, ticket, source, created_at_ms)";
const TICKET_WRITE: &str = "INSERT INTO ticket_writes
    (id, task_id, organization, azure_project, kind, ticket, content, card_id, tried_at_ms,
     result, created_at_ms, ended_at_ms)";

const OWN_TICKET: &str = "'task', 'dev.azure.com/example', 'Harbor', 4312, 'title', 1";

fn upgraded() -> Upgraded {
    Upgraded::from(V0_6_STEPS, ROWS)
}

fn with_computer() -> Upgraded {
    let upgraded = upgraded();
    upgraded.takes(COMPUTER, "'mini', 'Mac mini', 'mac-mini', NULL, NULL, 1");
    upgraded
}

#[test]
fn a_v0_6_database_keeps_its_rows_and_gets_empty_tables() {
    let upgraded = upgraded();

    for table in ["projects", "tasks", "cards"] {
        assert_eq!(upgraded.count(table), 1, "{table}");
    }
    assert!(
        !upgraded
            .store
            .reader()
            .unwrap()
            .settings()
            .unwrap()
            .stay_awake
    );
    for table in [
        "computers",
        "handled_requests",
        "waiting_messages",
        "waiting_message_files",
        "copy_holders",
        "kept_copies",
        "second_targets",
        "task_pull_requests",
        "ticket_settings",
        "task_tickets",
        "ticket_writes",
    ] {
        assert_eq!(upgraded.count(table), 0, "{table}");
    }
}

#[test]
fn other_computers_stay_out_and_nothing_is_taken_over_until_someone_says_so() {
    let settings = upgraded()
        .raw
        .query_row(
            "SELECT let_computers_in, take_over_number FROM app_settings",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .unwrap();
    assert_eq!(settings, (0, 0));
}

#[test]
fn a_computer_has_its_own_name_and_address_and_a_last_view_has_its_time() {
    let upgraded = with_computer();
    upgraded.takes(COMPUTER, "'dell', 'Dell', 'dell', '{}', 5, 1");
    for values in [
        "'other', 'Mac mini', 'elsewhere', NULL, NULL, 1",
        "'other', 'Other', 'mac-mini', NULL, NULL, 1",
        "'other', '', 'elsewhere', NULL, NULL, 1",
        "'other', 'Other', '', NULL, NULL, 1",
        "'other', 'Other', 'elsewhere', '{}', NULL, 1",
        "'other', 'Other', 'elsewhere', NULL, 5, 1",
    ] {
        upgraded.refuses(COMPUTER, values);
    }
}

#[test]
fn a_request_number_is_taken_once_for_each_device() {
    let upgraded = upgraded();
    upgraded.takes(REQUEST, "'laptop', 'one', 1, NULL");
    upgraded.refuses(REQUEST, "'laptop', 'one', 2, NULL");
    upgraded.takes(REQUEST, "'phone', 'one', 1, 2");
    upgraded.takes(REQUEST, "'laptop', 'two', 1, 2");
}

#[test]
fn a_waiting_message_keeps_its_files_and_goes_with_its_computer() {
    let upgraded = with_computer();
    upgraded.takes(MESSAGE, "'one', 'mini', 'far-project', 'fix 4312', 1");
    upgraded.refuses(MESSAGE, "'one', 'mini', 'far-project', 'again', 1");
    upgraded.refuses(MESSAGE, "'two', 'unknown', 'far-project', 'lost', 1");
    upgraded.refuses(MESSAGE, "'two', 'mini', '', 'no project', 1");
    upgraded.takes(FILE, "'one', 0, 'log.txt', x'61'");
    upgraded.refuses(FILE, "'one', 0, 'same-place.txt', x'61'");
    upgraded.refuses(FILE, "'one', 1, 'empty.txt', x''");
    upgraded.refuses(FILE, "'two', 0, 'no-message.txt', x'61'");

    upgraded
        .raw
        .execute("DELETE FROM computers WHERE id = 'mini'", [])
        .unwrap();
    assert_eq!(upgraded.count("waiting_messages"), 0);
    assert_eq!(upgraded.count("waiting_message_files"), 0);
}

#[test]
fn a_copy_has_one_row_for_each_holder_and_each_computer() {
    let upgraded = with_computer();
    upgraded.takes(HOLDER, "'laptop', 'Laptop', NULL, 0, 1");
    upgraded.refuses(HOLDER, "'laptop', 'Laptop', 5, 1, 1");
    upgraded.refuses(HOLDER, "'phone', 'Phone', NULL, -1, 1");
    upgraded.takes(KEPT, "'mini', 5, 1, 1");
    upgraded.refuses(KEPT, "'mini', 6, 1, 1");
    upgraded.refuses(KEPT, "'unknown', NULL, 0, 1");
}

#[test]
fn a_project_has_one_second_target_that_names_a_branch() {
    let upgraded = upgraded();
    upgraded.refuses(SECOND_TARGET, "'harbor', '', 1, NULL, NULL");
    upgraded.refuses(SECOND_TARGET, "'harbor', 'test/integration', 1, '', NULL");
    upgraded.takes(
        SECOND_TARGET,
        "'harbor', 'test/integration', 1, 'waiting', 'tester'",
    );
    upgraded.refuses(SECOND_TARGET, "'harbor', 'other', 0, NULL, NULL");
}

#[test]
fn a_task_has_one_open_pull_request_for_each_target() {
    let upgraded = upgraded();
    let row = |id: &str, target: &str, url: &str, state: &str, ended: &str| {
        format!(
            "'{id}', 'task', '{target}', 'work', 'abc', 'abc', 0, {url}, '{state}', NULL, 1, {ended}"
        )
    };
    upgraded.takes(PULL_REQUEST, &row("a", "dev", "NULL", "open", "NULL"));
    upgraded.takes(PULL_REQUEST, &row("b", "test", "'u/1'", "merged", "2"));
    upgraded.takes(PULL_REQUEST, &row("c", "test", "'u/2'", "open", "NULL"));
    for values in [
        row("d", "test", "'u/3'", "open", "NULL"),
        row("d", "test", "'u/1'", "closed", "2"),
        row("d", "test", "'u/3'", "merged", "NULL"),
        row("d", "main", "'u/3'", "open", "2"),
        row("d", "main", "NULL", "merged", "2"),
        row("d", "main", "'u/3'", "other", "2"),
    ] {
        upgraded.refuses(PULL_REQUEST, &values);
    }
}

#[test]
fn a_pull_request_from_a_separate_branch_names_the_task_commit_it_carries() {
    let upgraded = upgraded();
    let row = |task_head: &str| {
        format!(
            "'a', 'task', 'test', 'work-for-test', 'abc', '{task_head}', 0, NULL, 'open', NULL, 1, NULL"
        )
    };
    upgraded.refuses(PULL_REQUEST, &row(""));
    upgraded.takes(PULL_REQUEST, &row("def"));
    let heads = upgraded
        .raw
        .query_row(
            "SELECT head, task_head FROM task_pull_requests",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .unwrap();
    assert_eq!(heads, ("abc".to_owned(), "def".to_owned()));
}

#[test]
fn ticket_comments_do_not_go_by_themselves_until_switched_on() {
    let upgraded = upgraded();
    upgraded.takes(
        "INSERT INTO ticket_settings (project_id, organization, azure_project)",
        "'harbor', 'dev.azure.com/example', 'Harbor'",
    );
    let on: i64 = upgraded
        .raw
        .query_row("SELECT send_comments FROM ticket_settings", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(on, 0);
}

#[test]
fn a_task_has_one_own_ticket_that_says_where_it_came_from() {
    let upgraded = upgraded();
    for values in [
        "'task', '', 'Harbor', 4312, 'title', 1",
        "'task', 'dev.azure.com/example', '', 4312, 'title', 1",
        "'task', 'dev.azure.com/example', 'Harbor', 0, 'title', 1",
        "'task', 'dev.azure.com/example', 'Harbor', 4312, '', 1",
        "'unknown', 'dev.azure.com/example', 'Harbor', 4312, 'title', 1",
    ] {
        upgraded.refuses(TASK_TICKET, values);
    }
    upgraded.takes(TASK_TICKET, OWN_TICKET);
    upgraded.refuses(
        TASK_TICKET,
        "'task', 'dev.azure.com/example', 'Harbor', 4313, 'title', 1",
    );
}

#[test]
fn a_comment_without_a_card_goes_only_to_the_own_ticket_of_its_task() {
    let upgraded = upgraded();
    upgraded
        .raw
        .execute_batch(
            "INSERT INTO tasks
                 (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms)
             VALUES ('other', 'harbor', 'work', 'brief', 'waiting', 2, 1, 1);",
        )
        .unwrap();
    let row = |id: &str, task: &str, place: &str, ticket: &str, card: &str| {
        format!(
            "'{id}', '{task}', {place}, 'comment', {ticket}, 'done', {card}, NULL, NULL, 1, NULL"
        )
    };
    let own = "'dev.azure.com/example', 'Harbor'";
    upgraded.refuses(TICKET_WRITE, &row("a", "task", own, "4312", "NULL"));

    upgraded.takes(TASK_TICKET, OWN_TICKET);
    for values in [
        row("a", "task", own, "4313", "NULL"),
        row("a", "other", own, "4312", "NULL"),
        row(
            "a",
            "task",
            "'dev.azure.com/other', 'Harbor'",
            "4312",
            "NULL",
        ),
        row(
            "a",
            "task",
            "'dev.azure.com/example', 'Other'",
            "4312",
            "NULL",
        ),
    ] {
        upgraded.refuses(TICKET_WRITE, &values);
    }
    upgraded.takes(TICKET_WRITE, &row("a", "task", own, "4312", "NULL"));
    upgraded.takes(TICKET_WRITE, &row("b", "task", own, "4313", "'card'"));

    for change in [
        "UPDATE ticket_writes SET ticket = 4313 WHERE id = 'a'",
        "UPDATE ticket_writes SET task_id = 'other' WHERE id = 'a'",
        "UPDATE ticket_writes SET organization = 'dev.azure.com/other' WHERE id = 'a'",
        "UPDATE ticket_writes SET azure_project = 'Other' WHERE id = 'a'",
        "UPDATE ticket_writes SET card_id = NULL WHERE id = 'b'",
    ] {
        assert!(upgraded.raw.execute(change, []).is_err(), "{change}");
    }
    let changed = upgraded
        .raw
        .execute(
            "UPDATE ticket_writes SET ticket = 4312, card_id = NULL WHERE id = 'b'",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
}

#[test]
fn a_wrong_own_ticket_can_be_corrected_after_a_comment_went_to_it() {
    let upgraded = upgraded();
    let comment = |id: &str, ticket: i64| {
        format!(
            "'{id}', 'task', 'dev.azure.com/example', 'Harbor', 'comment', {ticket}, 'done', NULL, 2, NULL, 1, NULL"
        )
    };
    let run = |change: &str| {
        let changed = upgraded
            .raw
            .execute(change, [])
            .unwrap_or_else(|error| panic!("{change}: {error}"));
        assert_eq!(changed, 1, "{change}");
    };
    upgraded.takes(TASK_TICKET, OWN_TICKET);
    upgraded.takes(TICKET_WRITE, &comment("old", 4312));
    upgraded.takes(TICKET_WRITE, &comment("older", 4312));

    run("UPDATE task_tickets SET ticket = 4313");
    run("UPDATE ticket_writes SET result = 'sent', ended_at_ms = 3 WHERE id = 'old'");
    let old = upgraded
        .raw
        .query_row(
            "SELECT ticket, result FROM ticket_writes WHERE id = 'old'",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .unwrap();
    assert_eq!(old, (4312, "sent".to_owned()));
    upgraded.refuses(TICKET_WRITE, &comment("next", 4312));
    upgraded.takes(TICKET_WRITE, &comment("next", 4313));

    run("DELETE FROM task_tickets");
    run(
        "UPDATE ticket_writes SET ticket = 4312, result = 'failed', ended_at_ms = 4 WHERE id = 'older'",
    );
    upgraded.refuses(TICKET_WRITE, &comment("last", 4313));
}

#[test]
fn a_ticket_write_other_than_a_comment_has_a_card() {
    let upgraded = upgraded();
    upgraded.takes(TASK_TICKET, OWN_TICKET);
    let row = |kind: &str, ticket: &str, card: &str| {
        format!(
            "'{kind}', 'task', 'dev.azure.com/example', 'Harbor', '{kind}', {ticket}, '{{}}', {card}, NULL, NULL, 1, NULL"
        )
    };
    upgraded.refuses(TICKET_WRITE, &row("state", "4312", "NULL"));
    upgraded.refuses(TICKET_WRITE, &row("create", "NULL", "NULL"));
    upgraded.refuses(TICKET_WRITE, &row("delete", "4312", "'card'"));
    upgraded.takes(TICKET_WRITE, &row("comment", "4312", "NULL"));
    upgraded.takes(TICKET_WRITE, &row("state", "4312", "'card'"));
    upgraded.takes(TICKET_WRITE, &row("create", "NULL", "'card'"));
}

#[test]
fn a_ticket_write_that_was_sent_names_its_ticket_and_when_it_was_tried() {
    let upgraded = upgraded();
    let row = |kind: &str, ticket: &str, tried: &str, result: &str, ended: &str| {
        format!(
            "'a', 'task', 'dev.azure.com/example', 'Harbor', '{kind}', {ticket}, '{{}}', 'card', {tried}, {result}, 1, {ended}"
        )
    };
    for values in [
        row("comment", "NULL", "NULL", "NULL", "NULL"),
        row("create", "NULL", "2", "'sent'", "3"),
        row("create", "7", "NULL", "'sent'", "3"),
        row("create", "7", "2", "'sent'", "NULL"),
        row("create", "7", "2", "NULL", "3"),
        row("create", "7", "2", "'maybe'", "3"),
    ] {
        upgraded.refuses(TICKET_WRITE, &values);
    }
    upgraded.takes(TICKET_WRITE, &row("create", "7", "2", "'sent'", "3"));
}

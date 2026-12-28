#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

use std::path::{Path, PathBuf};

use crewdeck_store::{BatchState, Store};
use crewdeck_types::ProjectId;
use rusqlite::Connection;
use tempfile::TempDir;

const V0_5_STEPS: usize = 32;
const PROJECT: &str = "018f3f3c-7f42-7000-8000-000000000001";
const ROWS: &str = "
    INSERT INTO projects (id, name, repo_path, created_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000001', 'harbor', '/repos/harbor', 1);
    INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000002', '018f3f3c-7f42-7000-8000-000000000001',
            'work', 'brief', 'running', 1, 1, 1);
    INSERT INTO merge_batches (id, project_id, base, base_head, head, state, created_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000003', '018f3f3c-7f42-7000-8000-000000000001',
            'main', 'base-head', 'combined', 'open', 1);
    INSERT INTO service_keys (id, service, name, created_at_ms, updated_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000004', 'GitLab', 'work', 1, 1);
";

const HOST: &str =
    "INSERT INTO code_hosts (id, address, kind, key_service, key_name, created_at_ms)";
const CHECK: &str = "INSERT INTO project_checks (id, project_id, position, command)";
const CHECK_RUN: &str = "INSERT INTO check_runs
    (id, project_id, base, base_head, head, command, result, started_at_ms, ended_at_ms)";
const HOOK: &str = "INSERT INTO hooks
    (id, name, project_id, kind, command, key_service, key_name, enabled, paused_reason,
     last_event_seq, created_at_ms)";
const HOOK_RUN: &str = "INSERT INTO hook_runs
    (id, hook_id, task_id, event, event_seq, result, created_at_ms, ended_at_ms, next_try_at_ms)";

struct Upgraded {
    _dir: TempDir,
    store: Store,
    raw: Connection,
}

fn steps() -> Vec<PathBuf> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut steps = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    steps.sort();
    steps
}

fn upgraded() -> Upgraded {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let old = Connection::open(&path).unwrap();
    for step in &steps()[..V0_5_STEPS] {
        old.execute_batch(&std::fs::read_to_string(step).unwrap())
            .unwrap();
    }
    old.pragma_update(None, "user_version", i64::try_from(V0_5_STEPS).unwrap())
        .unwrap();
    old.execute_batch(ROWS).unwrap();
    drop(old);

    let store = Store::open(&path).unwrap();
    let raw = Connection::open(&path).unwrap();
    raw.pragma_update(None, "foreign_keys", true).unwrap();
    Upgraded {
        _dir: dir,
        store,
        raw,
    }
}

impl Upgraded {
    fn takes(&self, insert: &str, values: &str) {
        self.raw
            .execute(&format!("{insert} VALUES ({values})"), [])
            .unwrap_or_else(|error| panic!("{values}: {error}"));
    }

    fn refuses(&self, insert: &str, values: &str) {
        let inserted = self.raw.execute(&format!("{insert} VALUES ({values})"), []);
        assert!(inserted.is_err(), "{values}");
    }

    fn count(&self, table: &str) -> i64 {
        self.raw
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }
}

#[test]
fn a_v0_5_database_keeps_its_rows_and_gets_empty_tables() {
    let upgraded = upgraded();

    let project: ProjectId = PROJECT.parse().unwrap();
    let reader = upgraded.store.reader().unwrap();
    assert_eq!(reader.projects().unwrap()[0].name, "harbor");
    assert_eq!(reader.service_keys().unwrap()[0].name, "work");
    let batch = reader.open_merge_batches(project).unwrap().remove(0);
    assert_eq!(batch.state, BatchState::Open);
    assert_eq!(batch.change.project_id, project);
    assert_eq!(batch.change.head, "combined");
    let finish_mode: String = upgraded
        .raw
        .query_row("SELECT finish_mode FROM merge_batches", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(finish_mode, "land");
    for table in [
        "code_hosts",
        "project_checks",
        "check_runs",
        "hooks",
        "hook_runs",
    ] {
        assert_eq!(upgraded.count(table), 0, "{table}");
    }
}

#[test]
fn a_code_host_has_one_row_for_each_address_and_a_known_kind() {
    let upgraded = upgraded();
    upgraded.takes(HOST, "'a', 'gitlab.com', 'gitLab', 'GitLab', 'work', 1");
    upgraded.takes(
        HOST,
        "'b', 'dev.azure.com/example', 'azureDevOps', 'Azure DevOps', 'work', 1",
    );
    upgraded.refuses(HOST, "'c', 'gitlab.com', 'gitLab', 'GitLab', 'home', 1");
    upgraded.refuses(HOST, "'d', 'example.com', 'other', 'Other', 'work', 1");
    upgraded.refuses(HOST, "'e', 'example.com', 'gitLab', 'GitLab', '', 1");
}

#[test]
fn a_project_has_at_most_five_checks_with_thirty_minutes_each() {
    let upgraded = upgraded();
    for position in 0..5 {
        upgraded.takes(
            CHECK,
            &format!("'check-{position}', '{PROJECT}', {position}, '[\"cargo\",\"test\"]'"),
        );
    }
    upgraded.refuses(CHECK, &format!("'sixth', '{PROJECT}', 5, '[\"true\"]'"));
    upgraded.refuses(CHECK, &format!("'twice', '{PROJECT}', 0, '[\"true\"]'"));
    let limit: i64 = upgraded
        .raw
        .query_row("SELECT max(time_limit_ms) FROM project_checks", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(limit, 30 * 60 * 1000);
}

#[test]
fn a_check_run_has_a_result_exactly_when_it_ended() {
    let upgraded = upgraded();
    let run = |id: &str, result: &str, ended: &str| {
        format!(
            "'{id}', '{PROJECT}', 'main', 'base-head', 'head', '[\"true\"]', {result}, 1, {ended}"
        )
    };
    upgraded.takes(CHECK_RUN, &run("running", "NULL", "NULL"));
    upgraded.takes(CHECK_RUN, &run("passed", "'passed'", "2"));
    upgraded.takes(CHECK_RUN, &run("again", "'timedOut'", "3"));
    upgraded.refuses(CHECK_RUN, &run("no-end", "'failed'", "NULL"));
    upgraded.refuses(CHECK_RUN, &run("no-result", "NULL", "2"));
    upgraded.refuses(CHECK_RUN, &run("unknown", "'maybe'", "2"));
}

#[test]
fn only_a_script_hook_has_a_command_and_only_a_hook_that_is_off_has_a_reason() {
    let upgraded = upgraded();
    upgraded.takes(
        HOOK,
        "'a', 'Team', NULL, 'teams', NULL, 'Teams', 'team', 1, NULL, 0, 1",
    );
    upgraded.takes(
        HOOK,
        &format!(
            "'b', 'Ticket', '{PROJECT}', 'beforeStart', '[\"ticket\"]', NULL, NULL, 0, 'failed 10 times', 0, 1"
        ),
    );
    upgraded.refuses(
        HOOK,
        "'c', 'Script', NULL, 'script', NULL, NULL, NULL, 1, NULL, 0, 1",
    );
    upgraded.refuses(
        HOOK,
        "'d', 'Web', NULL, 'webhook', '[\"x\"]', 'Web', 'web', 1, NULL, 0, 1",
    );
    upgraded.refuses(
        HOOK,
        "'e', 'Web', NULL, 'webhook', NULL, 'Web', 'web', 1, 'why', 0, 1",
    );
}

#[test]
fn a_hook_that_sends_to_an_address_names_its_key_and_a_program_hook_has_none() {
    let upgraded = upgraded();
    let hook = |kind: &str, command: &str, service: &str, name: &str| {
        format!("'{kind}', '{kind}', NULL, '{kind}', {command}, {service}, {name}, 1, NULL, 0, 1")
    };
    for kind in ["webhook", "slack", "teams"] {
        for (service, name) in [
            ("NULL", "NULL"),
            ("'Chat'", "NULL"),
            ("NULL", "'team'"),
            ("''", "'team'"),
            ("'Chat'", "''"),
        ] {
            upgraded.refuses(HOOK, &hook(kind, "NULL", service, name));
        }
        upgraded.takes(HOOK, &hook(kind, "NULL", "'Chat'", "'team'"));
    }
    for kind in ["script", "beforeStart"] {
        let command = "'[\"true\"]'";
        for (service, name) in [("'Chat'", "'team'"), ("'Chat'", "NULL"), ("NULL", "'team'")] {
            upgraded.refuses(HOOK, &hook(kind, command, service, name));
        }
        upgraded.takes(HOOK, &hook(kind, command, "NULL", "NULL"));
    }
}

#[test]
fn a_hook_name_is_used_once_in_a_project_and_once_for_all_projects() {
    let upgraded = upgraded();
    let other = "018f3f3c-7f42-7000-8000-000000000009";
    upgraded.takes(
        "INSERT INTO projects (id, name, repo_path, created_at_ms)",
        &format!("'{other}', 'pier', '/repos/pier', 1"),
    );
    let hook = |id: &str, name: &str, project: &str| {
        format!("'{id}', '{name}', {project}, 'teams', NULL, 'Teams', 'team', 1, NULL, 0, 1")
    };
    let (harbor, pier) = (format!("'{PROJECT}'"), format!("'{other}'"));
    for (id, project) in [("a", "NULL"), ("b", &harbor), ("c", &pier)] {
        upgraded.takes(HOOK, &hook(id, "Team", project));
        upgraded.refuses(HOOK, &hook("again", "Team", project));
        upgraded.takes(HOOK, &hook(&format!("{id}-other"), "Other", project));
    }
}

#[test]
fn a_hook_gets_each_saved_event_once_and_its_runs_go_with_it() {
    let upgraded = upgraded();
    let task = "018f3f3c-7f42-7000-8000-000000000002";
    upgraded.takes(
        "INSERT INTO task_events (seq, task_id, at_ms, body)",
        &format!("7, '{task}', 1, '{{}}'"),
    );
    upgraded.takes(
        HOOK,
        "'a', 'Team', NULL, 'teams', NULL, 'Teams', 'team', 1, NULL, 0, 1",
    );
    let run = |id: &str, event_seq: &str, result: &str, ended: &str, next: &str| {
        format!("'{id}', 'a', '{task}', 'task.started', {event_seq}, {result}, 1, {ended}, {next}")
    };
    upgraded.takes(HOOK_RUN, &run("waiting", "7", "NULL", "NULL", "60000"));
    upgraded.refuses(HOOK_RUN, &run("twice", "7", "NULL", "NULL", "NULL"));
    upgraded.takes(HOOK_RUN, &run("text", "NULL", "'succeeded'", "2", "NULL"));
    upgraded.takes(
        HOOK_RUN,
        &run("text-again", "NULL", "'failed'", "2", "NULL"),
    );
    upgraded.refuses(HOOK_RUN, &run("over", "NULL", "'failed'", "2", "60000"));

    upgraded
        .raw
        .execute("DELETE FROM hooks WHERE id = 'a'", [])
        .unwrap();
    assert_eq!(upgraded.count("hook_runs"), 0);
}

#[test]
fn a_merge_batch_finishes_by_landing_or_by_pull_requests() {
    let upgraded = upgraded();
    let set = |mode: &str| {
        upgraded
            .raw
            .execute("UPDATE merge_batches SET finish_mode = ?1", [mode])
    };
    set("pullRequest").unwrap();
    set("other").unwrap_err();
}

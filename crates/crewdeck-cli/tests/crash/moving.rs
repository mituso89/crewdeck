use std::process::Output;

use crewdeck_types::{TaskRecord, moved_here, unsettled_move};

use super::*;

fn models_script(session: &str, turns: &Value) -> Value {
    let mut script = script_json(session, turns);
    script["configOptions"][0]["options"] = ["swe-2-1-medium", "sonnet", "opus", "gpt-6-luna"]
        .into_iter()
        .map(|model| json!({ "value": model, "name": model }))
        .collect();
    script
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn succeed(data: &Path, args: &[&str]) -> String {
    let output = run_cli(data, args);
    assert!(output.status.success(), "{args:?}: {}", text(&output));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn record(data: &Path, task: &str) -> TaskRecord {
    reader(data)
        .task_record(task.parse().expect("task id"))
        .expect("record")
        .expect("task")
}

fn has_crew_report(record: &TaskRecord) -> bool {
    record.messages.iter().any(|message| {
        matches!(
            message.body,
            crewdeck_types::InboxMessageBody::CrewReport { .. }
        )
    })
}

fn version_in(preview: &str) -> String {
    preview
        .lines()
        .find_map(|line| line.split_once(" --confirm "))
        .map(|(_, version)| version.to_owned())
        .expect("the preview names its version")
}

fn moved(data: &Path) -> Value {
    serde_json::from_str(&succeed(data, &["moved", "--json"])).expect("moved json")
}

fn spawn_opened_turn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"read_state","arguments":{},"saveAs":"state"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{state.tasks.0.task.id}}",
                "prompt":"go on with the work"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

impl CrashFixture {
    fn other_computer(&self) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let gh = self.gh();
        let remote = gh.state()["remote"].as_str().expect("remote").to_owned();
        run_git(
            dir.path(),
            &[
                "clone",
                "-q",
                "-c",
                "core.autocrlf=false",
                "-b",
                "main",
                &remote,
                "repo",
            ],
        );
        let repo = dir.path().join("repo");
        let origin = "https://github.com/acme/demo.git";
        run_git(&repo, &["remote", "set-url", "origin", origin]);
        run_git(
            &repo,
            &["config", &format!("url.{remote}.insteadOf"), origin],
        );
        Self {
            data: dir.path().join("data"),
            repo,
            marker: dir.path().join("crash.marker"),
            gh: Some(FakeGh {
                state: gh.state.clone(),
                log: gh.log.clone(),
                search_path: gh.search_path.clone(),
            }),
            dir,
        }
    }

    fn start(
        &self,
        point: Option<&str>,
        assistant: &Value,
        crew: &Value,
        agent: &str,
    ) -> support::CoreRun {
        write_script_value(
            &self.dir.path().join("assistant-script.json"),
            &models_script("assistant-session", assistant),
        );
        write_script_value(
            &self.dir.path().join("crew-script.json"),
            &models_script("crew-session", crew),
        );
        let core = start_core_with(self.dir.path(), &self.data, &self.env(point));
        let repo = self.repo.to_string_lossy().into_owned();
        succeed(&self.data, &["care", "quick", "--project", &repo]);
        succeed(&self.data, &["crew-agent", agent, "--project", &repo]);
        core
    }

    fn work_on_a_task(&self, point: Option<&str>, agent: &str) -> (support::CoreRun, String) {
        let mut turn = crew_commit_turn();
        turn["steps"]
            .as_array_mut()
            .expect("steps")
            .push(json!({"type":"writeFile","path":"draft.txt","contents":"half\n"}));
        let core = self.start(
            point,
            &json!([create_spawn_turn(), immediate_turn(), immediate_turn()]),
            &json!([turn, immediate_turn()]),
            agent,
        );
        say(&self.data, &self.repo, "add hello.txt");
        wait_for(
            || {
                tasks_json(&self.data).first().is_some_and(|task| {
                    let id = task["id"].as_str().expect("task id");
                    has_crew_report(&record(&self.data, id))
                })
            },
            "the crewmate's report",
        );
        let id = task_id(&self.data);
        (core, id)
    }

    fn move_away(&self, task: &str) {
        let version = version_in(&succeed(&self.data, &["move", task]));
        let said = succeed(&self.data, &["move", task, "--confirm", &version]);
        assert!(said.starts_with("moved task "), "{said}");
    }

    fn assert_moved(&self, task: &str) {
        let record = record(&self.data, task);
        assert_eq!(record.task.state, crewdeck_types::TaskState::Done);
        assert!(
            record
                .sessions
                .iter()
                .all(|session| session.state == SessionState::Closed),
            "{:?}",
            record.sessions
        );
        assert!(!self.data.join("worktrees").join(task).exists());
        assert_eq!(
            record
                .events
                .iter()
                .filter(|event| matches!(event.kind, TaskEventKind::MovedAway { .. }))
                .count(),
            1
        );
    }
}

fn moves_to_the_other_computer(agent: &str) {
    let here = CrashFixture::with_pull_requests();
    let (_core, task) = here.work_on_a_task(None, agent);
    let preview = succeed(&here.data, &["move", &task]);
    for part in [
        "Nothing was sent yet",
        "Repository: acme/demo (private",
        "- Add hello.txt",
        "- draft.txt",
        "committed hello.txt",
        "Edits that are not committed are sent too",
    ] {
        assert!(preview.contains(part), "{part}\n{preview}");
    }
    assert_eq!(moved(&here.data)["tasks"], json!([]));

    here.move_away(&task);

    here.assert_moved(&task);
    let there = here.other_computer();
    let _other = there.start(
        None,
        &json!([spawn_opened_turn(), immediate_turn(), immediate_turn()]),
        &json!([immediate_turn(), immediate_turn()]),
        agent,
    );
    assert!(succeed(&there.data, &["moved"]).contains("Add hello.txt"));
    let said = succeed(&there.data, &["open-moved", &task]);
    assert!(said.starts_with("opened task "), "{said}");
    let crew_log = there.dir.path().join("crew.jsonl");
    wait_for(
        || !received_prompts(&read_log_lines(&crew_log)).is_empty(),
        "the crewmate on the other computer",
    );

    let brief = received_prompts(&read_log_lines(&crew_log)).remove(0);
    assert!(brief.contains("moved here"), "{brief}");
    assert!(brief.contains("committed hello.txt"), "{brief}");
    assert!(brief.contains("add hello.txt to the repository"), "{brief}");
    let opened = task_id(&there.data);
    let worktree = there.data.join("worktrees").join(&opened);
    for (name, content) in [("hello.txt", "hello\n"), ("draft.txt", "half\n")] {
        assert_eq!(
            std::fs::read_to_string(worktree.join(name)).expect(name),
            content
        );
    }
    let arrived = record(&there.data, &opened);
    assert_eq!(arrived.sessions[0].agent.to_string(), agent);
    assert!(moved_here(&arrived.events).is_some());
    let again = succeed(&there.data, &["open-moved", &task]);
    assert!(again.starts_with("already opened here as task"), "{again}");
    assert!(succeed(&there.data, &["moved"]).starts_with("No moved tasks"));
    let late = run_cli(&here.data, &["open-moved", &task]);
    assert!(!late.status.success(), "{}", text(&late));
}

#[test]
fn a_newer_version_opens_where_the_earlier_one_was_opened() {
    let here = CrashFixture::with_pull_requests();
    let (_core, task) = here.work_on_a_task(None, "devin");
    let given_up = version_in(&succeed(&here.data, &["move", &task]));
    let objects = git_output(
        &here.repo,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objecttype) %(objectname)",
        ],
    );
    let mut show = vec!["show", "-s", "--format=%T %H"];
    show.extend(
        objects
            .lines()
            .filter_map(|line| line.strip_prefix("commit ")),
    );
    let commits = git_output(&here.repo, &show);
    let commit = commits
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{given_up} ")))
        .expect("the commit of the given up move");
    let reference = format!("refs/crewdeck/moved/{task}");
    run_git(
        &here.repo,
        &["push", "-q", "origin", &format!("{commit}:{reference}")],
    );
    let there = here.other_computer();
    let quiet = json!([immediate_turn(), immediate_turn(), immediate_turn()]);
    let _other = there.start(None, &quiet, &quiet, "devin");
    let said = succeed(&there.data, &["open-moved", &task]);
    assert!(said.starts_with("opened task "), "{said}");
    let earlier = task_id(&there.data);
    std::fs::write(
        here.data.join("worktrees").join(&task).join("newer.txt"),
        "newer\n",
    )
    .expect("newer work");
    let newer = version_in(&succeed(&here.data, &["move", &task]));
    let refused = run_cli(&here.data, &["move", &task, "--confirm", &newer]);
    assert!(text(&refused).contains("earlier version"), "{refused:?}");
    run_git(
        &here.repo,
        &["push", "-q", "origin", "--delete", &reference],
    );

    here.move_away(&task);

    assert_eq!(moved(&there.data)["tasks"][0]["id"], json!(task));
    let said = succeed(&there.data, &["open-moved", &task]);
    assert!(said.starts_with("opened task "), "{said}");
    assert!(!said.contains(&earlier), "{said}");
    let opened = said
        .trim_start_matches("opened task ")
        .split(' ')
        .next()
        .expect("task id");
    let again = succeed(&there.data, &["open-moved", &task]);
    assert!(
        again.starts_with(&format!("already opened here as task {opened} ")),
        "{again}"
    );
    assert_eq!(tasks_json(&there.data).len(), 2);
    assert_eq!(moved(&there.data)["tasks"], json!([]));
}

#[test]
fn a_devin_task_moves_to_the_other_computer() {
    moves_to_the_other_computer("devin");
}

#[test]
fn a_claude_task_moves_to_the_other_computer() {
    moves_to_the_other_computer("claude");
}

#[test]
fn a_codex_task_moves_to_the_other_computer() {
    moves_to_the_other_computer("codex");
}

#[test]
fn a_busy_crewmate_is_stopped_first_and_the_changed_work_is_shown_again() {
    let here = CrashFixture::with_pull_requests();
    let mut turn = crew_commit_turn();
    let steps = turn["steps"].as_array_mut().expect("steps");
    for tick in 0..600 {
        steps.push(json!({"type":"writeFile","path":format!("tick-{tick}.txt"),"contents":"x\n"}));
        steps.push(json!({"type":"sleepMs","ms":100}));
    }
    let _core = here.start(
        None,
        &json!([create_spawn_turn(), immediate_turn(), immediate_turn()]),
        &json!([turn]),
        "devin",
    );
    say(&here.data, &here.repo, "add hello.txt");
    let ticks = |task: &str| {
        std::fs::read_dir(here.data.join("worktrees").join(task)).map_or(0, |files| {
            files
                .filter_map(Result::ok)
                .filter(|file| file.file_name().to_string_lossy().starts_with("tick-"))
                .count()
        })
    };
    wait_for(
        || {
            tasks_json(&here.data)
                .first()
                .is_some_and(|task| ticks(task["id"].as_str().expect("task id")) > 0)
        },
        "the crewmate's first edits",
    );
    let task = task_id(&here.data);
    let old = version_in(&succeed(&here.data, &["move", &task]));
    let seen = ticks(&task);
    wait_for(|| ticks(&task) > seen, "an edit after the preview");
    assert_eq!(
        record(&here.data, &task).sessions[0].state,
        SessionState::Active
    );

    let changed = run_cli(&here.data, &["move", &task, "--confirm", &old]);

    assert_eq!(changed.status.code(), Some(1), "{}", text(&changed));
    let shown = String::from_utf8_lossy(&changed.stdout).into_owned();
    assert!(
        shown.contains("Nothing was sent, and the crewmate is now stopped"),
        "{}",
        text(&changed)
    );
    let stopped = record(&here.data, &task);
    assert_eq!(stopped.sessions[0].state, SessionState::Closed);
    assert!(unsettled_move(&stopped.events).is_none());
    assert_eq!(moved(&here.data)["tasks"], json!([]));

    let new = version_in(&shown);
    assert_ne!(new, old);
    let said = succeed(&here.data, &["move", &task, "--confirm", &new]);
    assert!(said.starts_with("moved task "), "{said}");
    here.assert_moved(&task);
}

#[test]
fn a_crewmate_that_is_starting_again_holds_the_move_back() {
    let here = CrashFixture::with_pull_requests();
    let recover = json!({
        "steps":[{"type":"mcpCall","tool":"recover_crewmate","arguments":{
            "taskId":"{{created.task.id}}"
        }}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let mut turns = vec![create_spawn_turn()];
    turns.resize(8, recover);
    let _core = here.start(None, &json!(turns), &json!([]), "devin");
    let turn = json!({
        "steps":[
            {"type":"writeFile","path":"draft.txt","contents":"half\n"},
            {"type":"exit","once":true}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let mut script = models_script("crew-session", &json!([turn, immediate_turn()]));
    let release = here.dir.path().join("release");
    script["sessionLoad"]["waitForFile"] = json!(release);
    write_script_value(&here.dir.path().join("crew-script.json"), &script);
    say(&here.data, &here.repo, "add hello.txt");
    let has_died = |task: &str| {
        record(&here.data, task).events.iter().any(|event| {
            matches!(
                event.kind,
                TaskEventKind::SessionStateChanged {
                    to: SessionState::Dead,
                    ..
                }
            )
        })
    };
    wait_for(
        || {
            tasks_json(&here.data)
                .first()
                .is_some_and(|task| has_died(task["id"].as_str().expect("task id")))
        },
        "the crewmate to die",
    );
    say(&here.data, &here.repo, "start the crewmate again");
    let crew_log = here.dir.path().join("crew.jsonl");
    let task = task_id(&here.data);
    let deadline = std::time::Instant::now() + support::DEADLINE;
    while !read_log_lines(&crew_log)
        .iter()
        .any(|line| line["type"] == "received" && line["message"]["method"] == "session/load")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the crewmate did not start again\nassistant: {:#?}\ncrew: {:#?}\nsessions: {:#?}",
            support::mcp_results(
                &read_log_lines(&here.dir.path().join("assistant.jsonl")),
                "recover_crewmate"
            ),
            read_log_lines(&crew_log),
            record(&here.data, &task).sessions
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    let refused = run_cli(&here.data, &["move", &task, "--confirm", "any"]);

    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
    assert!(
        text(&refused).contains("could not be stopped, so nothing was sent"),
        "{}",
        text(&refused)
    );
    assert!(unsettled_move(&record(&here.data, &task).events).is_none());
    assert_eq!(moved(&here.data)["tasks"], json!([]));

    std::fs::write(&release, "").expect("release the crewmate");
    wait_for(
        || {
            let record = record(&here.data, &task);
            record.sessions[0].state == SessionState::Active && has_crew_report(&record)
        },
        "the crewmate to be back and to end its turn",
    );
    here.move_away(&task);
    here.assert_moved(&task);
}

#[cfg(unix)]
#[test]
fn the_advice_after_a_failed_move_fits_whether_the_task_is_still_locked() {
    use std::os::unix::fs::PermissionsExt;

    for (loses_github, still_locked) in [(true, true), (false, false)] {
        let here = CrashFixture::with_pull_requests();
        let (_core, task) = here.work_on_a_task(None, "devin");
        let remote = here.gh().state()["remote"]
            .as_str()
            .expect("remote")
            .to_owned();
        let hook = Path::new(&remote).join("hooks/pre-receive");
        std::fs::create_dir_all(hook.parent().expect("hooks")).expect("hooks folder");
        let lose = if loses_github {
            format!("mv '{remote}' '{remote}.away'\n")
        } else {
            String::new()
        };
        std::fs::write(&hook, format!("#!/bin/sh\n{lose}exit 1\n")).expect("hook");
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("hook mode");
        let version = version_in(&succeed(&here.data, &["move", &task]));

        let failed = run_cli(&here.data, &["move", &task, "--confirm", &version]);

        let said = text(&failed);
        assert!(!failed.status.success(), "{said}");
        assert_eq!(
            unsettled_move(&record(&here.data, &task).events).is_some(),
            still_locked,
            "{said}"
        );
        assert_eq!(said.contains("stays locked here"), still_locked, "{said}");
        assert_eq!(
            said.contains("ask the assistant to go on"),
            !still_locked,
            "{said}"
        );
    }
}

fn crash_during_a_move(point: &str) {
    let here = CrashFixture::with_pull_requests();
    let (mut core, task) = here.work_on_a_task(Some(point), "devin");
    let version = version_in(&succeed(&here.data, &["move", &task]));
    let press = support::cli_command(&here.data)
        .args(["move", &task, "--confirm", &version])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("press Move");
    here.wait_crash_and_kill(&mut core);
    drop(core);
    let _ = press.wait_with_output();
    assert!(unsettled_move(&record(&here.data, &task).events).is_some());
    std::fs::remove_file(here.dir.path().join("crew.jsonl")).expect("old crew log");

    let _core = here.restart(
        &here.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &here.crew_script(&json!([immediate_turn()])),
    );

    assert_eq!(
        read_log_lines(&here.dir.path().join("crew.jsonl")),
        Vec::<Value>::new(),
        "no crewmate works on a task that may be on its way"
    );
    if point == "forge.move.after-push" {
        succeed(&here.data, &["move", &task]);
    } else {
        here.move_away(&task);
    }
    here.assert_moved(&task);
}

#[test]
fn a_crash_before_the_push_keeps_the_task_here_until_move_is_pressed_again() {
    crash_during_a_move("forge.move.after-lock");
}

#[test]
fn a_crash_after_the_push_is_finished_by_the_next_move() {
    crash_during_a_move("forge.move.after-push");
}

#[test]
fn a_crash_while_opening_a_moved_task_loses_nothing() {
    let here = CrashFixture::with_pull_requests();
    let (_core, task) = here.work_on_a_task(None, "devin");
    here.move_away(&task);
    let there = here.other_computer();
    let quiet = json!([immediate_turn(), immediate_turn()]);
    let mut core = there.start(
        Some("forge.open-moved.after-claim"),
        &quiet,
        &quiet,
        "devin",
    );
    let press = support::cli_command(&there.data)
        .args(["open-moved", &task])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("press Open");
    there.wait_crash_and_kill(&mut core);
    drop(core);
    let _ = press.wait_with_output();
    assert!(tasks_json(&there.data).is_empty());

    let _core = there.start(None, &quiet, &quiet, "devin");

    assert_eq!(moved(&there.data)["tasks"][0]["id"], json!(task));
    succeed(&there.data, &["open-moved", &task]);
    assert_eq!(tasks_json(&there.data).len(), 1);
}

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
        run_git(dir.path(), &["clone", "-q", "-b", "main", &remote, "repo"]);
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
                    record(&self.data, id).messages.iter().any(|message| {
                        matches!(
                            message.body,
                            crewdeck_types::InboxMessageBody::CrewReport { .. }
                        )
                    })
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
fn a_wrong_or_old_version_moves_nothing_and_keeps_the_crewmate() {
    let here = CrashFixture::with_pull_requests();
    let (_core, task) = here.work_on_a_task(None, "devin");
    let old = version_in(&succeed(&here.data, &["move", &task]));
    std::fs::write(
        here.data.join("worktrees").join(&task).join("late.txt"),
        "late\n",
    )
    .expect("late edit");

    let refused = run_cli(&here.data, &["move", &task, "--confirm", &old]);

    assert!(!refused.status.success());
    assert!(
        text(&refused).contains("nothing was sent"),
        "{}",
        text(&refused)
    );
    let record = record(&here.data, &task);
    assert_eq!(record.sessions[0].state, SessionState::Active);
    assert_eq!(moved(&here.data)["tasks"], json!([]));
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

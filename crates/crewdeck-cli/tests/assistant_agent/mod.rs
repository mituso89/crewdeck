use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::{AgentProfile, Launch};
use crewdeck_core::{AgentProfiles, AssistantSeat};
use crewdeck_store::Store;
use crewdeck_types::{AgentKind, InboxRecipient, Project, SubmitText};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::support::{
    fake_agent_path, immediate_turn, init_repo, mcp_results, read_log_lines, received_prompts,
    wait_for, write_script,
};

struct Studio {
    dir: tempfile::TempDir,
    store: Arc<Store>,
    project: Project,
    profiles: AgentProfiles,
}

fn scripted(mut profile: AgentProfile, dir: &Path, name: &str) -> AgentProfile {
    profile.launch = Launch::new(fake_agent_path());
    profile.launch.args = vec![
        "--script".to_owned(),
        dir.join(format!("{name}.json"))
            .to_string_lossy()
            .into_owned(),
        "--log".to_owned(),
        dir.join(format!("{name}.jsonl"))
            .to_string_lossy()
            .into_owned(),
    ];
    profile
}

fn create_task_turn(title: &str, sleep_ms: u64) -> Value {
    json!({
        "steps":[
            {"type":"sleepMs","ms":sleep_ms},
            {"type":"mcpCall","tool":"create_task","arguments":{"title":title,"brief":"brief"}}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

impl Studio {
    async fn new(devin_turns: &Value, claude_turns: &Value) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        init_repo(&repo);
        for (name, model, turns) in [
            ("devin", "swe-2-1-medium", devin_turns),
            ("claude", "sonnet", claude_turns),
            ("crew", "swe-2", &json!([immediate_turn()])),
        ] {
            let path = dir.path().join(format!("{name}.json"));
            write_script(&path, &format!("{name}-session"), &[model], turns);
        }
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).expect("store"));
        store
            .writer()
            .set_assistant_agent(AgentKind::Devin)
            .await
            .expect("devin first");
        let project = crewdeck_core::ensure_project(&store, &repo)
            .await
            .expect("project");
        let profiles = AgentProfiles {
            devin_assistant: scripted(AgentProfile::devin(), dir.path(), "devin"),
            claude_assistant: scripted(AgentProfile::claude(), dir.path(), "claude"),
            claude_program: fake_agent_path(),
            crew: vec![scripted(AgentProfile::devin(), dir.path(), "crew")],
        };
        Self {
            dir,
            store,
            project,
            profiles,
        }
    }

    async fn start(&self, agent: AgentKind) -> AssistantSeat {
        let seat = crewdeck_core::start_assistant(
            Arc::clone(&self.store),
            &self.dir.path().join("data"),
            self.profiles.assistant_runtime(agent),
            self.profiles.crew_runtimes(),
        )
        .await;
        assert_eq!(seat.down_reason(), None);
        seat
    }

    async fn say(&self, text: &str) {
        crewdeck_core::submit_text(
            &self.store,
            SubmitText {
                project_id: self.project.id,
                text: text.to_owned(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
    }

    async fn choose(&self, agent: AgentKind) {
        crewdeck_core::set_assistant_agent(&self.store, agent)
            .await
            .expect("choose");
    }

    fn log(&self, name: &str) -> Vec<Value> {
        read_log_lines(&self.dir.path().join(format!("{name}.jsonl")))
    }

    fn work_prompts(&self, name: &str) -> usize {
        received_prompts(&self.log(name))
            .iter()
            .filter(|prompt| prompt.as_str() != "/effort")
            .count()
    }

    fn waiting_messages(&self) -> usize {
        self.store
            .reader()
            .expect("reader")
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .expect("inbox")
            .len()
    }

    fn task_titles(&self) -> Vec<String> {
        self.store
            .reader()
            .expect("reader")
            .snapshot()
            .expect("snapshot")
            .tasks
            .into_iter()
            .map(|task| task.title)
            .collect()
    }

    async fn stop(self, seat: AssistantSeat) {
        seat.shutdown().await;
        self.store.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_the_assistant_finishes_the_turn_and_the_new_one_answers_the_next_message() {
    let studio = Studio::new(
        &json!([create_task_turn("From Devin", 1_500)]),
        &json!([create_task_turn("From Claude", 0)]),
    )
    .await;
    let mut seat = studio.start(AgentKind::Devin).await;
    studio.say("first").await;
    wait_for(|| studio.work_prompts("devin") == 1, "the first turn");
    studio.say("second").await;
    studio.choose(AgentKind::Claude).await;
    let (_quit, quitting) = watch::channel(false);
    let changed = seat
        .follow_setting(&studio.store, &studio.profiles, quitting.clone())
        .await
        .expect("follow");
    assert!(changed);
    assert_eq!(seat.agent(), AgentKind::Claude);
    assert_eq!(seat.down_reason(), None);
    wait_for(|| studio.waiting_messages() == 0, "both messages");

    assert_eq!(studio.work_prompts("devin"), 1);
    assert_eq!(studio.work_prompts("claude"), 1);
    let mut titles = studio.task_titles();
    titles.sort();
    assert_eq!(titles, ["From Claude", "From Devin"]);
    let again = seat
        .follow_setting(&studio.store, &studio.profiles, quitting)
        .await
        .expect("follow");
    assert!(!again);
    studio.stop(seat).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_sent_during_the_change_is_answered_exactly_once() {
    let studio = Studio::new(
        &json!([create_task_turn("Kept", 0)]),
        &json!([create_task_turn("Kept", 0)]),
    )
    .await;
    let mut seat = studio.start(AgentKind::Devin).await;
    studio.choose(AgentKind::Claude).await;
    let (_quit, quitting) = watch::channel(false);
    let (_, changed) = tokio::join!(
        studio.say("while changing"),
        seat.follow_setting(&studio.store, &studio.profiles, quitting)
    );
    assert_eq!(changed, Ok(true));
    wait_for(|| studio.waiting_messages() == 0, "the message");
    assert_eq!(
        studio.work_prompts("devin") + studio.work_prompts("claude"),
        1
    );
    assert_eq!(studio.task_titles(), ["Kept"]);
    studio.stop(seat).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_during_a_change_stops_quickly_and_keeps_the_message() {
    let studio = Studio::new(
        &json!([create_task_turn("Never", 120_000)]),
        &json!([create_task_turn("After the restart", 0)]),
    )
    .await;
    let mut seat = studio.start(AgentKind::Devin).await;
    studio.say("first").await;
    wait_for(|| studio.work_prompts("devin") == 1, "the first turn");
    studio.choose(AgentKind::Claude).await;
    let (quit, quitting) = watch::channel(false);
    let follow = async {
        tokio::time::timeout(
            Duration::from_secs(30),
            seat.follow_setting(&studio.store, &studio.profiles, quitting),
        )
        .await
        .expect("a quit does not wait for the turn")
        .expect("follow")
    };
    let quit_soon = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        quit.send(true).expect("quit");
    };
    let (changed, ()) = tokio::join!(follow, quit_soon);
    assert!(!changed);
    assert_eq!(seat.agent(), AgentKind::Devin);
    seat.shutdown().await;
    assert_eq!(studio.waiting_messages(), 1);
    assert_eq!(studio.work_prompts("claude"), 0);

    let seat = studio.start(AgentKind::Claude).await;
    wait_for(|| studio.waiting_messages() == 0, "the kept message");
    assert_eq!(studio.task_titles(), ["After the restart"]);
    studio.stop(seat).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_while_the_new_assistant_starts_ends_it_and_keeps_the_message() {
    let studio = Studio::new(
        &json!([]),
        &json!([create_task_turn("After the restart", 0)]),
    )
    .await;
    let script = studio.dir.path().join("claude.json");
    let normal = std::fs::read(&script).expect("script");
    crate::hang_at_startup(&script);
    let mut seat = studio.start(AgentKind::Devin).await;
    studio.choose(AgentKind::Claude).await;
    let log = studio.dir.path().join("claude.jsonl");
    let (quit, quitting) = watch::channel(false);
    let follow = async {
        tokio::time::timeout(
            Duration::from_secs(30),
            seat.follow_setting(&studio.store, &studio.profiles, quitting),
        )
        .await
        .expect("a quit does not wait for the new assistant")
        .expect("follow")
    };
    let quit_once_it_starts = async {
        while crate::processes::agent_pids(&log).is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        studio.say("while it starts").await;
        quit.send(true).expect("quit");
    };
    let (changed, ()) = tokio::join!(follow, quit_once_it_starts);
    assert!(!changed);
    for pid in crate::processes::agent_pids(&log) {
        wait_for(
            || !crate::processes::process_running(pid),
            "the starting assistant to end",
        );
    }
    seat.shutdown().await;
    assert_eq!(studio.waiting_messages(), 1);

    std::fs::write(&script, normal).expect("script");
    let seat = studio.start(AgentKind::Claude).await;
    wait_for(|| studio.waiting_messages() == 0, "the kept message");
    assert_eq!(studio.task_titles(), ["After the restart"]);
    studio.stop(seat).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_assistant_resumes_its_session_after_a_restart() {
    let state = json!({
        "steps":[{"type":"mcpCall","tool":"read_state","arguments":{}}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let studio = Studio::new(&json!([]), &json!([state])).await;
    studio.choose(AgentKind::Claude).await;
    let seat = studio.start(AgentKind::Claude).await;
    assert_eq!(seat.first_session_resumed(), Some(false));
    studio.say("first").await;
    wait_for(|| studio.waiting_messages() == 0, "the first message");
    seat.shutdown().await;

    let seat = studio.start(AgentKind::Claude).await;
    assert_eq!(seat.first_session_resumed(), Some(true));
    studio.say("second").await;
    wait_for(|| studio.waiting_messages() == 0, "the second message");
    assert_eq!(mcp_results(&studio.log("claude"), "read_state").len(), 2);
    studio.stop(seat).await;
}

#[cfg(unix)]
mod first_start {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use super::{
        AgentKind, AgentProfile, AgentProfiles, Arc, Launch, Path, Store, Value, fake_agent_path,
        immediate_turn, init_repo, json, scripted, wait_for, write_script,
    };
    use crate::support::{cli_command, git_output, run_cli, start_command, wait_for_ready};

    fn program(path: &Path, body: &str) -> PathBuf {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("program");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        path.to_path_buf()
    }

    async fn settled(devin: Option<&str>, claude: bool) -> (AgentKind, Option<AgentKind>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing");
        let devin = devin.map(|body| program(&dir.path().join("devin"), body));
        let mut devin_assistant = AgentProfile::devin();
        devin_assistant.launch = Launch::new(devin.unwrap_or_else(|| missing.clone()));
        let profiles = AgentProfiles {
            devin_assistant,
            claude_assistant: scripted(AgentProfile::claude(), dir.path(), "claude"),
            claude_program: if claude { fake_agent_path() } else { missing },
            crew: Vec::new(),
        };
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).expect("store"));
        let used = crewdeck_core::settle_assistant_agent(&store, &profiles)
            .await
            .expect("settle");
        let kept = crewdeck_core::chosen_assistant_agent(&store)
            .await
            .expect("chosen");
        store.close().await;
        (used, kept)
    }

    #[tokio::test]
    async fn the_first_start_picks_the_agent_that_is_there() {
        let signed_in = "echo 'Logged in'; echo 'User: example'";
        let signed_out = "echo 'Not logged in. Run devin auth login.'";
        let (devin, claude) = (AgentKind::Devin, AgentKind::Claude);
        for (found, claude_found, expected) in [
            (Some(signed_in), true, (devin, Some(devin))),
            (Some(signed_in), false, (devin, Some(devin))),
            (Some(signed_out), true, (claude, Some(claude))),
            (None, true, (claude, Some(claude))),
            (None, false, (devin, None)),
        ] {
            assert_eq!(
                settled(found, claude_found).await,
                expected,
                "{} {claude_found}",
                json!(found)
            );
        }
    }

    fn review_turn() -> Value {
        json!({
            "steps":[{"type":"mcpCall","tool":"report_status","arguments":{
                "reason":"the change is sound",
                "review":{"verdict":"looksGood","findings":[]}
            }}],
            "response":{"stopReason":"end_turn","usage":null}
        })
    }

    #[test]
    fn with_only_claude_installed_a_message_is_built_reviewed_and_landed_without_devin() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (home, bin) = (dir.path().join("home"), dir.path().join("bin"));
        let (data, repo) = (dir.path().join("data"), dir.path().join("repo"));
        for path in [&home, &bin] {
            std::fs::create_dir_all(path).expect("directory");
        }
        init_repo(&repo);
        let (script, log) = (
            dir.path().join("agent.json"),
            dir.path().join("agent.jsonl"),
        );
        write_script(
            &script,
            "claude-session-{pid}",
            &["default", "fable", "opus", "sonnet", "haiku"],
            &json!([crate::crew_commit_turn(), immediate_turn()]),
        );
        let mut agent: Value =
            serde_json::from_slice(&std::fs::read(&script).expect("script")).expect("json");
        agent["limitedTurns"] = json!({
            "none":[
                crate::create_spawn_turn(),
                crate::settle_done_turn(),
                crate::settle_done_turn(),
                immediate_turn(),
                immediate_turn()
            ],
            "readOnly":[review_turn()]
        });
        agent["resolvedModels"] = json!({
            "opus":"claude-opus-5-5",
            "sonnet":"claude-sonnet-5-5"
        });
        std::fs::write(&script, agent.to_string()).expect("script");
        for name in ["claude", "node"] {
            program(&bin.join(name), "exit 1");
        }
        program(
            &bin.join("npx"),
            &format!(
                "exec '{}' --script '{}' --log '{}' \"$@\"",
                fake_agent_path().display(),
                script.display(),
                log.display()
            ),
        );
        let mut command = cli_command(&data);
        command
            .arg("run")
            .env_clear()
            .env("HOME", &home)
            .env("SHELL", "/bin/false")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        let mut core = start_command(dir.path(), command);
        wait_for_ready(&core);

        crate::say(&data, &repo, "add hello.txt");
        wait_for(
            || !crate::cards_json(&data, &repo).is_empty(),
            "the merge card",
        );
        let card = crate::cards_json(&data, &repo).remove(0);
        assert_eq!(card["title"], "Merge \"Add hello.txt\"?", "{card}");
        assert!(
            card["bodyHtml"]
                .as_str()
                .is_some_and(|body| body.contains("claude-sonnet-5-5 on Claude")),
            "{card}"
        );
        crate::answer(&data, card["id"].as_str().expect("card id"), "land");
        wait_for(
            || {
                crate::tasks_json(&data, &repo)
                    .first()
                    .is_some_and(|task| task["state"] == "done")
            },
            "the task to settle",
        );
        assert_eq!(
            git_output(&repo, &["ls-tree", "--name-only", "main"]),
            "README.md\nhello.txt"
        );
        assert_eq!(
            String::from_utf8_lossy(&run_cli(&data, &["assistant-agent"]).stdout),
            "the assistant agent is claude\n"
        );
        crate::interrupt_core(&mut core);
        let printed = format!("{}{}", core.stdout(), core.stderr()).to_lowercase();
        assert!(!printed.contains("devin"), "{printed}");
    }
}

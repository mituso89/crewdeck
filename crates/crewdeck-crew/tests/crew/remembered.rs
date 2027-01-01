use crate::support::{Fixture, base_script, wait_for_turn};
use crewdeck_crew::SpawnRequest;
use crewdeck_types::{AgentKind, Card, CardPurpose, TaskEventKind};
use serde_json::{Value, json};

fn allow_and_always(agent: AgentKind) -> Value {
    match agent {
        AgentKind::Devin => json!([
            {"optionId":"allow_always","name":"Always allow","kind":"allow_always"},
            {"optionId":"switch_bypass","name":"Bypass","kind":"allow_once"},
            {"optionId":"allow_once","name":"Allow once","kind":"allow_once"},
            {"optionId":"reject_once","name":"Reject","kind":"reject_once"}
        ]),
        AgentKind::Claude => json!([
            {"optionId":"allow-always","name":"Always allow","kind":"allow_always"},
            {"optionId":"allow-once","name":"Allow once","kind":"allow_once"},
            {"optionId":"reject-once","name":"Reject","kind":"reject_once"}
        ]),
        AgentKind::Codex => json!([
            {"optionId":"allow_always","name":"Always allow","kind":"allow_always"},
            {"optionId":"allow_once","name":"Allow once","kind":"allow_once"},
            {"optionId":"reject_once","name":"Reject","kind":"reject_once"}
        ]),
    }
}

fn shell_turn(agent: AgentKind, id: &str, command: &str) -> Value {
    let mut update = json!({
        "sessionUpdate":"tool_call",
        "toolCallId":id,
        "title":command,
        "kind":"execute",
        "status":"pending",
        "rawInput":{"command":command}
    });
    let mut asked = json!({"toolCallId":id});
    match agent {
        AgentKind::Devin => {
            update["name"] = json!("exec");
            asked["_meta"] = json!({
                "cognition.ai/editableCommand":command,
                "cognition.ai/permissionRule":"Exec(npm)"
            });
        }
        AgentKind::Claude => {
            update["name"] = json!("Bash");
            update["_meta"] = json!({"claudeCode":{"toolName":"Bash"}});
            update["rawInput"]["description"] = json!("Run the tests");
            asked["name"] = json!("Bash");
            asked["title"] = json!(command);
            asked["kind"] = json!("execute");
            asked["status"] = json!("pending");
            asked["rawInput"] = update["rawInput"].clone();
        }
        AgentKind::Codex => {
            asked["title"] = json!(command);
            asked["kind"] = json!("execute");
            asked["rawInput"] = json!({"command":command});
        }
    }
    json!({
        "steps":[
            {"type":"update","update":update},
            {"type":"permission","toolCall":asked,"options":allow_and_always(agent)}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn claude_shell_turn(id: &str, folders: &[&str]) -> Value {
    let mut turn = shell_turn(AgentKind::Claude, id, "npm test");
    let steps = turn["steps"].as_array_mut().expect("steps");
    for folder in folders {
        steps.insert(1, json!({"type":"shellHook","toolUseId":id,"cwd":folder}));
    }
    turn
}

fn script_with(agent: AgentKind, turns: &[Value]) -> Value {
    let mut script = base_script(&json!(turns));
    if agent != AgentKind::Devin {
        script["configOptions"] = json!([{
            "id":"model",
            "name":"Model",
            "type":"select",
            "currentValue":"test-model",
            "options":[{"value":"test-model","name":"test-model"}]
        }]);
    }
    script
}

fn script(agent: AgentKind, commands: &[&str]) -> Value {
    let turns = commands
        .iter()
        .enumerate()
        .map(|(index, command)| shell_turn(agent, &format!("call-{index}"), command))
        .collect::<Vec<_>>();
    script_with(agent, &turns)
}

async fn fixture_for(agent: AgentKind, commands: &[&str], remembered: &[&str]) -> Fixture {
    let fixture = Fixture::new(&json!([])).await;
    fixture.rewrite_script(&script(agent, commands));
    let writer = fixture.store.writer();
    writer
        .set_project_crew_agent(fixture.task.project_id, agent)
        .await
        .expect("crew agent");
    for command in remembered {
        writer
            .remember_command(fixture.task.project_id, (*command).to_owned())
            .await
            .expect("remember");
    }
    fixture
}

fn permission_cards(fixture: &Fixture) -> Vec<Card> {
    fixture
        .store
        .reader()
        .expect("reader")
        .cards(fixture.task.id)
        .expect("cards")
        .into_iter()
        .filter(|card| card.purpose == CardPurpose::Permission)
        .collect()
}

async fn next_card(fixture: &Fixture, already: usize) -> Card {
    let mut changes = fixture.store.subscribe_cards();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(card) = permission_cards(fixture).into_iter().nth(already) {
                return card;
            }
            changes.changed().await.expect("card watch");
        }
    })
    .await
    .expect("timed out waiting for a permission card")
}

fn outcomes(fixture: &Fixture) -> Vec<String> {
    fixture
        .log_lines()
        .iter()
        .filter(|line| line["type"] == "permissionOutcome")
        .map(|line| {
            line["outcome"]["optionId"]
                .as_str()
                .unwrap_or("cancelled")
                .to_owned()
        })
        .collect()
}

fn allowed_in_activity(fixture: &Fixture) -> Vec<String> {
    fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.kind {
            TaskEventKind::RememberedCommandAllowed { command, .. } => Some(command),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_and_claude_get_a_one_time_allow_for_a_remembered_command() {
    for (agent, allow_once) in [
        (AgentKind::Devin, "allow_once"),
        (AgentKind::Claude, "allow-once"),
    ] {
        let fixture = fixture_for(agent, &["npm test"], &["npm test"]).await;
        if agent == AgentKind::Claude {
            fixture.rewrite_script(&script_with(agent, &[claude_shell_turn("call-0", &["."])]));
        }
        let supervisor = fixture.supervisor();
        let mut events = supervisor.subscribe();
        let session = supervisor
            .spawn(fixture.spawn_request("work"))
            .await
            .expect("spawn");
        wait_for_turn(&mut events, session.id).await;
        assert_eq!(outcomes(&fixture), [allow_once], "{agent}");
        assert!(permission_cards(&fixture).is_empty(), "{agent}");
        assert_eq!(allowed_in_activity(&fixture), ["npm test"], "{agent}");
        fixture.stop(supervisor).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_still_asks_for_a_remembered_command_and_offers_no_remember_choice() {
    let fixture = fixture_for(AgentKind::Codex, &["npm test"], &["npm test"]).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(SpawnRequest {
            mode: None,
            ..fixture.spawn_request("work")
        })
        .await
        .expect("spawn");
    let card = next_card(&fixture, 0).await;
    assert_eq!(card.remember_command, None);
    fixture
        .store
        .writer()
        .answer_decision(card.id, "allow", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    assert_eq!(outcomes(&fixture), ["allow_once"]);
    assert!(allowed_in_activity(&fixture).is_empty());
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_agent_gets_a_warning_for_ssh_and_a_refusal_for_crewdeck_there() {
    for (agent, allow_once, reject_once) in [
        (AgentKind::Devin, "allow_once", "reject_once"),
        (AgentKind::Claude, "allow-once", "reject-once"),
        (AgentKind::Codex, "allow_once", "reject_once"),
    ] {
        let fixture = fixture_for(agent, &[], &[]).await;
        fixture.rewrite_script(&script_with(
            agent,
            &[
                shell_turn(agent, "call-0", "ssh mac-mini uptime"),
                shell_turn(agent, "call-1", "ssh mac-mini crewdeck-cli tasks"),
                json!({"steps":[],"response":{"stopReason":"end_turn","usage":null}}),
            ],
        ));
        let supervisor = fixture.supervisor();
        let mut events = supervisor.subscribe();
        let mut request = fixture.spawn_request("work");
        if agent == AgentKind::Codex {
            request.mode = None;
        }
        let session = supervisor.spawn(request).await.expect("spawn");
        let card = next_card(&fixture, 0).await;
        assert_eq!(card.remember_command, None, "{agent}");
        assert!(
            card.body_html
                .contains("<p class=\"warning\">Warning: This command reaches another computer"),
            "{agent}: {}",
            card.body_html
        );
        fixture
            .store
            .writer()
            .answer_decision(card.id, "allow", None)
            .await
            .expect("answer");
        wait_for_turn(&mut events, session.id).await;

        supervisor.steer(session.id, "again").await.expect("steer");
        wait_for_turn(&mut events, session.id).await;
        assert_eq!(outcomes(&fixture), [allow_once, reject_once], "{agent}");
        assert_eq!(permission_cards(&fixture).len(), 1, "{agent}");
        fixture.stop(supervisor).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remembering_on_a_card_and_deleting_both_apply_to_the_running_crewmate() {
    let fixture = fixture_for(AgentKind::Devin, &["npm test"; 4], &[]).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let card = next_card(&fixture, 0).await;
    assert_eq!(card.remember_command.as_deref(), Some("npm test"));
    fixture
        .store
        .writer()
        .allow_and_remember(card.id)
        .await
        .expect("allow and remember");
    wait_for_turn(&mut events, session.id).await;
    assert!(allowed_in_activity(&fixture).is_empty());

    supervisor.steer(session.id, "again").await.expect("steer");
    wait_for_turn(&mut events, session.id).await;
    assert_eq!(permission_cards(&fixture).len(), 1);
    assert_eq!(allowed_in_activity(&fixture), ["npm test"]);

    fixture
        .store
        .writer()
        .forget_command(fixture.task.project_id, "npm test".to_owned())
        .await
        .expect("forget");
    supervisor.steer(session.id, "again").await.expect("steer");
    let asked_again = next_card(&fixture, 1).await;
    fixture
        .store
        .writer()
        .answer_decision(asked_again.id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    assert_eq!(
        outcomes(&fixture),
        ["allow_once", "allow_once", "reject_once"]
    );
    assert_eq!(allowed_in_activity(&fixture), ["npm test"]);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remembered_command_still_works_after_a_restart() {
    let fixture = fixture_for(AgentKind::Devin, &["npm test"], &["npm test"]).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&script(AgentKind::Devin, &["npm test"]));
    let mut events = supervisor.subscribe();
    supervisor.resume_all().await.expect("resume");
    supervisor.steer(session.id, "again").await.expect("steer");
    wait_for_turn(&mut events, session.id).await;
    assert!(permission_cards(&fixture).is_empty());
    assert_eq!(allowed_in_activity(&fixture), ["npm test", "npm test"]);
    fixture.stop(supervisor).await;
}

async fn assert_plain_card_then_reject(fixture: &Fixture, already: usize) {
    let card = next_card(fixture, already).await;
    assert_eq!(card.remember_command, None);
    fixture
        .store
        .writer()
        .answer_decision(card.id, "reject", None)
        .await
        .expect("answer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_shell_in_another_folder_gets_a_card_until_it_is_back() {
    let fixture = fixture_for(AgentKind::Claude, &[], &["npm test"]).await;
    fixture.rewrite_script(&script_with(
        AgentKind::Claude,
        &[
            claude_shell_turn("call-0", &["."]),
            claude_shell_turn("call-1", &["ui"]),
            claude_shell_turn("call-2", &["."]),
        ],
    ));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;

    supervisor.steer(session.id, "again").await.expect("steer");
    assert_plain_card_then_reject(&fixture, 0).await;
    wait_for_turn(&mut events, session.id).await;

    supervisor.steer(session.id, "again").await.expect("steer");
    wait_for_turn(&mut events, session.id).await;
    assert_eq!(permission_cards(&fixture).len(), 1);
    assert_eq!(allowed_in_activity(&fixture), ["npm test", "npm test"]);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_shell_with_no_clear_folder_report_gets_a_card() {
    for folders in [&[][..], &[".", "ui"], &["ui", "."]] {
        let fixture = fixture_for(AgentKind::Claude, &[], &["npm test"]).await;
        fixture.rewrite_script(&script_with(
            AgentKind::Claude,
            &[claude_shell_turn("call-0", folders)],
        ));
        let supervisor = fixture.supervisor();
        let mut events = supervisor.subscribe();
        let session = supervisor
            .spawn(fixture.spawn_request("work"))
            .await
            .expect("spawn");
        assert_plain_card_then_reject(&fixture, 0).await;
        wait_for_turn(&mut events, session.id).await;
        assert!(allowed_in_activity(&fixture).is_empty(), "{folders:?}");
        fixture.stop(supervisor).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_report_from_before_a_restart_does_not_count_after_it() {
    let fixture = fixture_for(AgentKind::Claude, &[], &["npm test"]).await;
    let mut reported_only = claude_shell_turn("call-1", &["."]);
    reported_only["steps"].as_array_mut().expect("steps").pop();
    fixture.rewrite_script(&script_with(AgentKind::Claude, &[reported_only]));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&script_with(
        AgentKind::Claude,
        &[
            claude_shell_turn("call-1", &[]),
            claude_shell_turn("call-2", &["."]),
        ],
    ));
    let mut events = supervisor.subscribe();
    supervisor.resume_all().await.expect("resume");
    supervisor.steer(session.id, "again").await.expect("steer");
    assert_plain_card_then_reject(&fixture, 0).await;
    wait_for_turn(&mut events, session.id).await;
    assert!(allowed_in_activity(&fixture).is_empty());

    supervisor.steer(session.id, "again").await.expect("steer");
    wait_for_turn(&mut events, session.id).await;
    assert_eq!(permission_cards(&fixture).len(), 1);
    assert_eq!(allowed_in_activity(&fixture), ["npm test"]);
    fixture.stop(supervisor).await;
}

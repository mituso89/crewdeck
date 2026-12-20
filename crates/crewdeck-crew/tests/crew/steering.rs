use std::sync::Arc;

use crate::support::{
    TEST_START_MS, base_script, crew_acknowledgements, immediate_turn, methods, next_event,
    received_prompts, spawn_and_wait, wait_for_death, wait_for_turn,
};
use crewdeck_acp::{SteerMode, StopReason};
use crewdeck_crew::CrewEvent;
use crewdeck_types::{InboxMessageBody, SessionState, TaskEventKind};
use serde_json::json;

fn permission_step() -> serde_json::Value {
    json!({
        "type":"permission",
        "toolCall":{
            "toolCallId":"call-1",
            "title":"touch gate.txt",
            "kind":"execute",
            "status":"pending",
            "_meta":{"cognition.ai/editableCommand":"touch gate.txt"}
        },
        "options":[
            {"optionId":"allow_once","name":"Allow","kind":"allow_once"},
            {"optionId":"reject_once","name":"Reject","kind":"reject_once"}
        ]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_merges_into_the_running_turn_for_devin() {
    let fixture = crate::support::Fixture::new(&json!([
        {"steps":[{"type":"waitForSteer"}],"response":{"stopReason":"end_turn","usage":null}}
    ]))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("first"))
        .await
        .expect("spawn");
    fixture
        .wait_for_log(|lines| !received_prompts(lines).is_empty())
        .await;
    supervisor.steer(session.id, "second").await.expect("steer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    let turn_end = lines
        .iter()
        .position(|line| line["type"] == "turnEnd" && line["index"] == 0)
        .expect("turn end");
    let prompt_positions: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            line["type"] == "received" && line["message"]["method"] == "session/prompt"
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(prompt_positions.len(), 2);
    assert!(prompt_positions.iter().all(|position| *position < turn_end));
    assert_eq!(received_prompts(&lines), vec!["first", "second"]);
    assert!(fixture.crew_messages(session.id).is_empty());
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_waits_for_the_next_turn_when_the_profile_queues() {
    steer_waits_for_the_next_turn(SteerMode::Queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_never_cuts_the_running_turn_short_when_the_profile_interrupts() {
    steer_waits_for_the_next_turn(SteerMode::Interrupt).await;
}

async fn steer_waits_for_the_next_turn(steer: SteerMode) {
    let fixture = crate::support::Fixture::with_steer(
        &json!([
            {"steps":[permission_step()],"response":{"stopReason":"end_turn","usage":null}},
            immediate_turn()
        ]),
        steer,
    )
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("first"))
        .await
        .expect("spawn");
    let permission = fixture
        .wait_for_first_mate(|message| {
            matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        })
        .await;
    let InboxMessageBody::PermissionRequested { card_id, .. } = permission.body else {
        panic!("not a permission message")
    };
    supervisor.steer(session.id, "second").await.expect("steer");
    fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    let first_end = lines
        .iter()
        .position(|line| line["type"] == "turnEnd" && line["index"] == 0)
        .expect("first end");
    let prompt_positions: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            line["type"] == "received" && line["message"]["method"] == "session/prompt"
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(prompt_positions.len(), 2);
    assert!(prompt_positions[0] < first_end);
    assert!(prompt_positions[1] > first_end);
    assert_eq!(received_prompts(&lines), vec!["first", "second"]);
    assert!(
        !lines
            .iter()
            .any(|line| line["message"]["method"] == "session/cancel")
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_sent_while_the_app_is_down_is_delivered_after_resume() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let mut events = supervisor.subscribe();
    crewdeck_inbox::Inbox::new(Arc::clone(&fixture.store))
        .post_user_text(fixture.recipient(session.id), "while down")
        .await
        .expect("steer while down");
    let results = supervisor.resume_all().await.expect("resume all");
    assert_eq!(results.len(), 1);
    let (resumed_id, result) = results.into_iter().next().expect("resume result");
    assert_eq!(resumed_id, session.id);
    crate::support::resumed(result);
    wait_for_turn(&mut events, session.id).await;
    assert!(received_prompts(&fixture.log_lines()).contains(&"while down".to_owned()));
    assert!(fixture.crew_messages(session.id).is_empty());
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_in_flight_at_shutdown_is_redelivered_after_resume() {
    let fixture = crate::support::Fixture::new(&json!([
        {"steps":[{"type":"waitForCancel"}],"response":{"stopReason":"cancelled","usage":null}}
    ]))
    .await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("in flight"))
        .await
        .expect("spawn");
    fixture
        .wait_for_log(|lines| received_prompts(lines) == ["in flight"])
        .await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let mut events = supervisor.subscribe();
    fixture.clock.advance_to(TEST_START_MS + 6_000);
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    let results = supervisor.resume_all().await.expect("resume all");
    assert_eq!(results.len(), 1);
    let (resumed_id, result) = results.into_iter().next().expect("resume result");
    assert_eq!(resumed_id, session.id);
    crate::support::resumed(result);
    wait_for_turn(&mut events, session.id).await;
    let acknowledgements =
        crew_acknowledgements(&fixture.dir.path().join("crewdeck.db"), session.id);
    assert_eq!(acknowledgements, vec![Some(TEST_START_MS + 6_000)]);
    let prompts = received_prompts(&fixture.log_lines());
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[0], "in flight");
    assert!(
        prompts[1].starts_with("An earlier attempt to deliver this message did not finish."),
        "redelivery context: {}",
        prompts[1]
    );
    assert!(
        prompts[1].ends_with("\n\nin flight"),
        "the original prompt survives the note: {}",
        prompts[1]
    );
    assert!(fixture.crew_messages(session.id).is_empty());
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupt_cancels_the_running_turn() {
    let fixture = crate::support::Fixture::new(&json!([
        {"steps":[{"type":"waitForCancel"}],"response":{"stopReason":"cancelled","usage":null}}
    ]))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    fixture
        .wait_for_log(|lines| received_prompts(lines) == ["work"])
        .await;
    supervisor.interrupt(session.id).await.expect("interrupt");
    loop {
        match next_event(&mut events).await {
            CrewEvent::TurnEnded {
                session_id,
                outcome,
            } if session_id == session.id => {
                assert_eq!(outcome.stop_reason, StopReason::Cancelled);
                break;
            }
            _ => {}
        }
    }
    assert!(methods(&fixture.log_lines()).contains(&"session/cancel".to_owned()));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_dies_during_a_turn_marks_the_session_dead() {
    let fixture = crate::support::Fixture::new(&json!([
        {"steps":[{"type":"exit"}],"response":{"stopReason":"end_turn","usage":null}}
    ]))
    .await;
    fixture.clock.advance_to(TEST_START_MS + 3_000);
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("boom"))
        .await
        .expect("spawn");
    let reason = wait_for_death(&mut events, session.id).await;
    assert_eq!(reason, "the agent process exited");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    assert_eq!(fixture.crew_messages(session.id).len(), 1);
    let death_message = fixture
        .first_mate_messages()
        .into_iter()
        .find(|message| {
            matches!(
                &message.body,
                InboxMessageBody::SessionDied { session_id, .. } if *session_id == session.id
            )
        })
        .expect("death message");
    assert_eq!(death_message.created_at_ms, TEST_START_MS + 3_000);
    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| {
        event.at_ms == TEST_START_MS + 3_000
            && matches!(
                event.kind,
                TaskEventKind::SessionStateChanged {
                    to: SessionState::Dead,
                    ..
                }
            )
    }));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_dies_while_idle_is_marked_dead() {
    let fixture = crate::support::Fixture::new(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null},"exitAfterResponse":true}
    ]))
    .await;
    fixture.clock.advance_to(TEST_START_MS + 3_000);
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect("spawn");
    wait_for_death(&mut events, session.id).await;
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    let death_message = fixture
        .first_mate_messages()
        .into_iter()
        .find(|message| {
            matches!(
                &message.body,
                InboxMessageBody::SessionDied { session_id, .. } if *session_id == session.id
            )
        })
        .expect("death message");
    assert_eq!(death_message.created_at_ms, TEST_START_MS + 3_000);
    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| {
        event.at_ms == TEST_START_MS + 3_000
            && matches!(
                event.kind,
                TaskEventKind::SessionStateChanged {
                    to: SessionState::Dead,
                    ..
                }
            )
    }));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dead_session_recovers_and_redelivers_pending_messages() {
    let fixture = crate::support::Fixture::new(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null},"exitAfterResponse":true}
    ]))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect("spawn");
    wait_for_death(&mut events, session.id).await;
    supervisor
        .steer(session.id, "after death")
        .await
        .expect("steer");
    fixture.clock.advance_to(TEST_START_MS + 4_000);
    fixture.rewrite_script(&base_script(&json!([immediate_turn(), immediate_turn()])));
    let row = supervisor.recover(session.id).await.expect("recover");
    assert_eq!(row.state, SessionState::Active);
    fixture.wait_for_crew_empty(session.id).await;
    assert!(received_prompts(&fixture.log_lines()).contains(&"after death".to_owned()));
    assert!(fixture.crew_messages(session.id).is_empty());
    let events_read = fixture
        .store
        .reader()
        .unwrap()
        .events(fixture.task.id)
        .unwrap();
    assert!(events_read.iter().any(|event| {
        event.at_ms == TEST_START_MS + 4_000
            && matches!(
                event.kind,
                TaskEventKind::SessionStateChanged {
                    from: SessionState::Dead,
                    to: SessionState::Active,
                    ..
                }
            )
    }));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_sent_together_reach_the_agent_in_inbox_order() {
    let fixture = crate::support::Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    fixture.rewrite_script(&base_script(&json!([
        {
            "steps":[{"type":"waitForSteer"}],
            "response":{"stopReason":"end_turn","usage":null}
        },
        immediate_turn()
    ])));
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let session_id = fixture
        .store
        .reader()
        .expect("reader")
        .open_sessions()
        .expect("open sessions")
        .first()
        .expect("session")
        .id;
    let inbox = crewdeck_inbox::Inbox::new(Arc::clone(&fixture.store));
    for text in ["first", "second", "third"] {
        inbox
            .post_user_text(fixture.recipient(session_id), text)
            .await
            .expect("offline message");
    }
    let results = supervisor.resume_all().await.expect("resume all");
    assert_eq!(results.len(), 1);
    let (_, result) = results.into_iter().next().expect("resume result");
    crate::support::resumed(result);
    fixture.wait_for_crew_empty(session_id).await;
    let prompts = received_prompts(&fixture.log_lines());
    let offline: Vec<_> = prompts
        .iter()
        .filter(|text| ["first", "second", "third"].contains(&text.as_str()))
        .cloned()
        .collect();
    assert_eq!(offline, ["first", "second", "third"]);
    fixture.stop(supervisor).await;
}

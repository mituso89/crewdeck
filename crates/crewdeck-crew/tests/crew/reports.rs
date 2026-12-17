use crewdeck_types::InboxMessageBody;
use serde_json::{Value, json};

use crate::support::{Fixture, immediate_turn, spawn_and_wait};

fn message_chunk(text: &str) -> Value {
    json!({
        "type":"update",
        "update":{
            "sessionUpdate":"agent_message_chunk",
            "content":{"type":"text","text":text}
        }
    })
}

fn replying_turn(chunks: &[&str]) -> Value {
    json!({
        "steps":chunks.iter().map(|text| message_chunk(text)).collect::<Vec<_>>(),
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn crew_report(
    message: &crewdeck_types::InboxMessage,
) -> Option<(&str, crewdeck_types::AgentSessionId)> {
    match &message.body {
        InboxMessageBody::CrewReport { session_id, report } => Some((report, *session_id)),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_turns_reply_reaches_the_first_mate_once() {
    let fixture = Fixture::new(&json!([replying_turn(&["finished ", "the work"])])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let message = fixture
        .wait_for_first_mate(|message| crew_report(message).is_some())
        .await;
    assert_eq!(
        crew_report(&message),
        Some(("finished the work", session.id))
    );
    let messages = fixture.first_mate_messages();
    let reports: Vec<_> = messages
        .iter()
        .filter_map(|message| crew_report(message))
        .collect();
    assert_eq!(reports, vec![("finished the work", session.id)]);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_turn_without_a_reply_reaches_the_first_mate_with_the_fixed_report() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let message = fixture
        .wait_for_first_mate(|message| crew_report(message).is_some())
        .await;
    assert_eq!(
        crew_report(&message),
        Some((
            "The crewmate's turn ended (end turn) without a reply.",
            session.id
        ))
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_turn_report_includes_a_stop_reason_other_than_end_turn() {
    let mut turn = replying_turn(&["partial answer"]);
    turn["response"]["stopReason"] = json!("max_tokens");
    let fixture = Fixture::new(&json!([turn])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let message = fixture
        .wait_for_first_mate(|message| crew_report(message).is_some())
        .await;
    let (report, _) = crew_report(&message).expect("crew report");
    assert_eq!(
        report,
        "partial answer\n\nThe turn ended because of max tokens."
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_finished_turn_reply_is_capped_for_the_first_mate() {
    let long_reply: String = (0..8_100)
        .map(|index| char::from_digit((index % 36) as u32, 36).expect("digit"))
        .collect();
    let fixture = Fixture::new(&json!([replying_turn(&[&long_reply])])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let message = fixture
        .wait_for_first_mate(|message| crew_report(message).is_some())
        .await;
    let (report, _) = crew_report(&message).expect("crew report");
    let prefix = "...(earlier reply cut)\n";
    assert_eq!(report.chars().count(), 8_000);
    assert!(report.starts_with(prefix), "{report}");
    let keep = 8_000 - prefix.chars().count();
    let expected_tail: String = long_reply
        .chars()
        .skip(long_reply.chars().count() - keep)
        .collect();
    assert_eq!(report, format!("{prefix}{expected_tail}"));
    fixture.stop(supervisor).await;
}

use crate::support::{TEST_START_MS, base_script, immediate_turn, wait_for_turn};
use crewdeck_types::{CardShape, InboxMessageBody};
use serde_json::json;

fn options(values: &[(&str, &str)]) -> serde_json::Value {
    serde_json::Value::Array(
        values
            .iter()
            .map(|(id, kind)| json!({"optionId":id,"name":id,"kind":kind}))
            .collect(),
    )
}

fn permission_script(options: &serde_json::Value) -> serde_json::Value {
    json!([
        {
            "steps":[
                {"type":"update","update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"call-1",
                    "title":"touch gate.txt",
                    "kind":"execute",
                    "status":"pending",
                    "rawInput":{"command":"touch gate.txt"}
                }},
                {
                    "type":"permission",
                    "toolCall":{
                        "toolCallId":"call-1",
                        "_meta":{
                            "cognition.ai/editableCommand":"touch gate.txt",
                            "cognition.ai/permissionRule":"Exec(touch)"
                        }
                    },
                    "options":options,
                }
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])
}

async fn permission_message(
    fixture: &crate::support::Fixture,
) -> (crewdeck_types::CardId, crewdeck_types::InboxMessage) {
    let message = fixture
        .wait_for_first_mate(|message| {
            matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        })
        .await;
    let InboxMessageBody::PermissionRequested { card_id, .. } = message.body else {
        panic!("not a permission message")
    };
    (card_id, message)
}

async fn run_permission(options: serde_json::Value, answer: &str) -> Vec<serde_json::Value> {
    let fixture = crate::support::Fixture::new(&permission_script(&options)).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    fixture
        .store
        .writer()
        .answer_decision(card_id, answer, None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    fixture.stop(supervisor).await;
    lines
}

fn outcome(lines: &[serde_json::Value]) -> serde_json::Value {
    lines
        .iter()
        .find(|line| line["type"] == "permissionOutcome")
        .expect("permission outcome")["outcome"]
        .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_request_becomes_a_decision_card_for_the_first_mate() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, message) = permission_message(&fixture).await;
    assert!(matches!(
        message.body,
        InboxMessageBody::PermissionRequested { session_id, .. } if session_id == session.id
    ));
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    assert_eq!(card.title, "Permission: touch gate.txt");
    assert!(card.body_html.contains("touch gate.txt"));
    assert!(card.body_html.contains("Exec(touch)"));
    let CardShape::Decision {
        options, answer, ..
    } = card.shape
    else {
        panic!("not a decision")
    };
    assert_eq!(answer, None);
    let ids: Vec<_> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(ids, ["allow", "reject"]);
    assert_eq!(options[0].label, "Allow once");
    assert_eq!(options[1].label, "Reject");
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answering_allow_on_the_permission_card_allows_once() {
    let lines = run_permission(
        options(&[("allow_once", "allow_once"), ("reject_once", "reject_once")]),
        "allow",
    )
    .await;
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answering_reject_on_the_permission_card_rejects_once() {
    let lines = run_permission(
        options(&[("allow_once", "allow_once"), ("reject_once", "reject_once")]),
        "reject",
    )
    .await;
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_permission_card_never_offers_a_bypass_option() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("switch_bypass", "allow_always"),
        ("allow_always", "allow_always"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    let CardShape::Decision { options, .. } = card.shape else {
        panic!("not a decision")
    };
    let ids: Vec<_> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(ids, ["reject"]);
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
    assert_ne!(outcome["optionId"], "switch_bypass");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allow_once_option_with_the_wrong_wire_id_is_not_offered() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("different_allow", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    let CardShape::Decision { options, .. } = card.shape else {
        panic!("not a decision")
    };
    let ids: Vec<_> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(ids, ["reject"]);
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupting_a_permission_request_expires_the_card() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, message) = permission_message(&fixture).await;
    fixture.clock.advance_to(TEST_START_MS + 3_000);
    supervisor.interrupt(session.id).await.expect("interrupt");

    let mut changes = fixture.store.subscribe_cards();
    let expired = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let card = fixture
                .store
                .reader()
                .expect("reader")
                .card(card_id)
                .expect("card")
                .expect("card row");
            if let CardShape::Decision {
                expired_at_ms: Some(expired_at_ms),
                ..
            } = card.shape
            {
                break expired_at_ms;
            }
            changes.changed().await.expect("cards watch closed");
        }
    })
    .await
    .expect("timed out waiting for card expiry");
    assert_eq!(expired, TEST_START_MS + 3_000);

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
                crewdeck_types::TaskEventKind::DecisionExpired {
                    card_id: expired_card,
                    ref reason,
                } if expired_card == card_id && reason == "the permission request was withdrawn"
            )
    }));
    let conn = rusqlite::Connection::open(fixture.dir.path().join("crewdeck.db")).unwrap();
    let acknowledged: Option<i64> = conn
        .query_row(
            "SELECT acknowledged_at_ms FROM inbox_messages WHERE id = ?1",
            [message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(acknowledged, Some(TEST_START_MS + 3_000));
    let error = fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect_err("expired answer");
    assert!(
        matches!(error, crewdeck_store::Error::CardExpired(id) if id == card_id),
        "{error}"
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .open_decisions(fixture.task.id)
            .expect("open decisions")
            .is_empty()
    );
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_expires_a_waiting_permission_card_with_the_stop_reason() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    fixture.clock.advance_to(TEST_START_MS + 4_000);

    supervisor.shutdown().await;

    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    assert!(
        card.body_html.contains(
            "<p>This request ended when crewdeck stopped; the crewmate will ask again if it still needs this</p>"
        ),
        "{}",
        card.body_html
    );
    let reasons = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.kind {
            crewdeck_types::TaskEventKind::DecisionExpired {
                card_id: id,
                reason,
            } if id == card_id => Some(reason),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        vec![
            "This request ended when crewdeck stopped; the crewmate will ask again if it still needs this"
                .to_owned()
        ]
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_card_left_waiting_at_restart_is_expired() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, message) = permission_message(&fixture).await;
    fixture.clock.advance_to(TEST_START_MS + 4_000);

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let card_state = |fixture: &crate::support::Fixture| {
        let card = fixture
            .store
            .reader()
            .expect("reader")
            .card(card_id)
            .expect("card")
            .expect("card row");
        let CardShape::Decision {
            answer,
            expired_at_ms,
            ..
        } = card.shape
        else {
            panic!("not a decision")
        };
        (answer, expired_at_ms)
    };
    assert_eq!(card_state(&fixture), (None, Some(TEST_START_MS + 4_000)));

    fixture.rewrite_script(&base_script(&serde_json::json!([immediate_turn()])));
    let results = supervisor.resume_all().await.expect("resume all");
    assert_eq!(results.len(), 1);
    assert!(
        matches!(results[0].1, crewdeck_crew::ResumeOutcome::Resumed(_)),
        "{:?}",
        results[0].1
    );
    assert_eq!(results[0].0, session.id);
    assert_eq!(card_state(&fixture), (None, Some(TEST_START_MS + 4_000)));
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .open_decisions(fixture.task.id)
            .expect("open decisions")
            .is_empty()
    );
    assert!(
        fixture
            .first_mate_messages()
            .iter()
            .all(|pending| pending.id != message.id)
    );
    let expiries = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events")
        .into_iter()
        .filter(|event| {
            matches!(
                event.kind,
                crewdeck_types::TaskEventKind::DecisionExpired { card_id: id, .. } if id == card_id
            )
        })
        .count();
    assert_eq!(expiries, 1);
    let error = fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect_err("expired answer");
    assert!(
        matches!(error, crewdeck_store::Error::CardExpired(id) if id == card_id),
        "{error}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_after_a_crash_expires_the_permission_card_left_waiting() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, message) = permission_message(&fixture).await;
    fixture.clock.advance_to(TEST_START_MS + 4_000);

    let (fixture, supervisor) = fixture.crash(supervisor).await;
    let open_ids = |fixture: &crate::support::Fixture| {
        fixture
            .store
            .reader()
            .expect("reader")
            .open_decisions(fixture.task.id)
            .expect("open decisions")
            .into_iter()
            .map(|card| card.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(open_ids(&fixture), vec![card_id]);
    assert_eq!(
        fixture.session_row(session.id).state,
        crewdeck_types::SessionState::Active
    );

    fixture.clock.advance_to(TEST_START_MS + 6_000);
    fixture.rewrite_script(&base_script(&serde_json::json!([immediate_turn()])));
    let results = supervisor
        .recover_after_restart()
        .await
        .expect("recover after restart");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, session.id);
    assert!(
        matches!(results[0].2, crewdeck_crew::ResumeOutcome::Resumed(_)),
        "{:?}",
        results[0].1
    );

    assert!(open_ids(&fixture).is_empty());
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    assert!(matches!(
        card.shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: Some(at),
            ..
        } if at == TEST_START_MS + 6_000
    ));
    assert!(
        card.body_html.contains(
            "<p>This request ended when crewdeck stopped; the crewmate will ask again if it still needs this</p>"
        ),
        "{}",
        card.body_html
    );
    let reasons = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.kind {
            crewdeck_types::TaskEventKind::DecisionExpired {
                card_id: id,
                reason,
            } if id == card_id => Some(reason),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        vec![
            "This request ended when crewdeck stopped; the crewmate will ask again if it still needs this"
                .to_owned()
        ]
    );
    assert!(
        fixture
            .first_mate_messages()
            .iter()
            .all(|pending| pending.id != message.id)
    );
    fixture.stop(supervisor).await;
}

fn asking_mcp_turn(server: &str, tool: &str, rule: &str) -> serde_json::Value {
    json!([{
        "steps":[{
            "type":"mcpCall",
            "server":server,
            "tool":tool,
            "arguments":{"state":"waiting","reason":"need the user to pick a database"},
            "permission":{
                "toolCall":{
                    "toolCallId":format!("call-{tool}"),
                    "title":format!("Calling {tool} from {server}"),
                    "_meta":{"cognition.ai/permissionRule":rule}
                },
                "options":options(&[("allow_once", "allow_once"), ("reject_once", "reject_once")])
            }
        }],
        "response":{"stopReason":"end_turn","usage":null}
    }])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crewmate_may_use_its_own_crewdeck_tools_without_a_card() {
    let fixture = crate::support::Fixture::new(&asking_mcp_turn(
        "crewdeck",
        "report_status",
        "mcp__crewdeck__report_status",
    ))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    assert_eq!(outcome(&lines)["optionId"], "allow_once");
    let result = lines
        .iter()
        .find(|line| line["type"] == "mcpResult" && line["tool"] == "report_status")
        .expect("report_status ran");
    assert_eq!(
        result["result"]["structuredContent"]["state"], "waiting",
        "{result}"
    );
    let cards = fixture
        .store
        .reader()
        .expect("reader")
        .cards(fixture.task.id)
        .expect("cards");
    assert!(cards.is_empty(), "{cards:?}");
    assert!(
        fixture.first_mate_messages().iter().all(|message| {
            !matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        })
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_tool_permission_requests_still_become_cards() {
    for (server, tool, rule) in [
        ("github", "delete_repo", "mcp__github__delete_repo"),
        (
            "crewdeckx",
            "report_status",
            "mcp__crewdeckx__report_status",
        ),
        (
            "crewdeck_x",
            "report_status",
            "mcp__crewdeck_x__report_status",
        ),
        (
            "crewdeck__x",
            "report_status",
            "mcp__crewdeck__x__report_status",
        ),
        (
            "crewdeck",
            "report_status",
            "mcp__crewdeck__report_status_now",
        ),
        ("crewdeck", "report_status", "mcp__crewdeck__"),
        ("crewdeck", "report_status", "report_status"),
    ] {
        let fixture = crate::support::Fixture::new(&asking_mcp_turn(server, tool, rule)).await;
        let supervisor = fixture.supervisor();
        let mut events = supervisor.subscribe();
        let session = supervisor
            .spawn(fixture.spawn_request("work"))
            .await
            .expect("spawn");
        let (card_id, _) = permission_message(&fixture).await;
        let card = fixture
            .store
            .reader()
            .expect("reader")
            .card(card_id)
            .expect("card")
            .expect("card row");
        assert!(card.body_html.contains(rule), "{rule}: {}", card.body_html);
        fixture
            .store
            .writer()
            .answer_decision(card_id, "reject", None)
            .await
            .expect("answer");
        wait_for_turn(&mut events, session.id).await;
        let lines = fixture.log_lines();
        assert_eq!(outcome(&lines)["optionId"], "reject_once", "{rule}");
        assert!(
            lines
                .iter()
                .any(|line| line["type"] == "mcpRejected" && line["tool"] == tool),
            "{rule}"
        );
        fixture.stop(supervisor).await;
    }
}

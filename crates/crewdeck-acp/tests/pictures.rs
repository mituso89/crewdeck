mod support;

use crewdeck_acp::{AgentRuntime, AgentSession, Error, PermissionDecision, Prompt, PromptPart};
use crewdeck_types::AttachmentType;
use serde_json::json;
use support::{FakeFixture, base_script, close_session, decision_handler};

fn prompt() -> Prompt {
    Prompt(vec![
        PromptPart::Text("look".to_owned()),
        PromptPart::Picture {
            media_type: AttachmentType::Webp,
            content: vec![0, 1, 254, 255],
        },
    ])
}

fn fixture(image: bool) -> FakeFixture {
    let mut script = base_script(&json!([
        {"steps":[],"response":{"stopReason":"end_turn","usage":null}}
    ]));
    script["initialize"]["image"] = json!(image);
    FakeFixture::new(&script)
}

#[tokio::test]
async fn a_picture_goes_as_an_image_block_when_the_agent_accepts_it() {
    let fixture = fixture(true);
    let started = fixture
        .runtime()
        .new_session(fixture.start_request(decision_handler(PermissionDecision::Cancel)))
        .await
        .expect("session");
    assert!(started.session.accepts_pictures());
    started.session.prompt(prompt()).await.expect("prompt");
    close_session(started.session.clone()).await;
    let lines = fixture.log_lines();
    let sent = lines
        .iter()
        .find(|line| line["message"]["method"] == "session/prompt")
        .expect("prompt in log");
    assert_eq!(
        sent["message"]["params"]["prompt"],
        json!([
            {"type":"text","text":"look"},
            {"type":"image","data":"AAH+/w==","mimeType":"image/webp"}
        ])
    );
}

#[tokio::test]
async fn a_picture_is_never_dropped_for_an_agent_that_does_not_accept_it() {
    let fixture = fixture(false);
    let started = fixture
        .runtime()
        .new_session(fixture.start_request(decision_handler(PermissionDecision::Cancel)))
        .await
        .expect("session");
    assert!(!started.session.accepts_pictures());
    let refused = started.session.prompt(prompt()).await;
    assert!(
        matches!(refused, Err(Error::PicturesNotAccepted { .. })),
        "{refused:?}"
    );
    close_session(started.session.clone()).await;
    assert!(
        fixture
            .log_lines()
            .iter()
            .all(|line| line["message"]["method"] != "session/prompt")
    );
}

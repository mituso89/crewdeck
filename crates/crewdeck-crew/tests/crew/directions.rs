use crewdeck_types::SessionState;
use serde_json::json;

use crate::cloud::{cloud_script, make_cloud_project};
use crate::support::{Fixture, base_script, immediate_turn, received_prompts, spawn_and_wait};

async fn add_direction(fixture: &Fixture, text: &str) {
    fixture
        .store
        .writer()
        .add_direction(None, text)
        .await
        .expect("direction");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_reaches_the_next_crewmate_and_not_one_that_is_steered_or_resumed() {
    let fixture = Fixture::new(&json!([immediate_turn(), immediate_turn()])).await;
    add_direction(&fixture, "write the tests first").await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "build it").await;
    add_direction(&fixture, "never use tabs").await;

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    supervisor.resume_all().await.expect("resume all");
    supervisor
        .steer(session.id, "carry on")
        .await
        .expect("steer");
    let lines = fixture
        .wait_for_log(|lines| received_prompts(lines).len() == 2)
        .await;

    let prompts = received_prompts(&lines);
    assert_eq!(prompts[0].matches("- write the tests first\n").count(), 1);
    assert!(!prompts[0].contains("never use tabs"), "{}", prompts[0]);
    assert!(prompts[0].ends_with("build it"), "{}", prompts[0]);
    assert!(!prompts[1].contains("tests first"), "{}", prompts[1]);
    assert!(!prompts[1].contains("never use tabs"), "{}", prompts[1]);

    supervisor.close(session.id).await.expect("close");
    let mut script = base_script(&json!([immediate_turn()]));
    script["sessionNew"]["sessionId"] = json!("next-session");
    fixture.rewrite_script(&script);
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "build more").await;
    let prompts = received_prompts(&fixture.log_lines());
    let next = prompts.last().expect("next prompt");
    assert_eq!(next.matches("- write the tests first\n").count(), 1);
    assert_eq!(next.matches("- never use tabs\n").count(), 1);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_cut_off_by_a_crash_is_delivered_again_with_its_directions_once() {
    let fixture = Fixture::new(&json!([
        {"steps":[{"type":"sleepMs","ms":60_000}],"response":{"stopReason":"end_turn","usage":null}}
    ]))
    .await;
    add_direction(&fixture, "write the tests first").await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("build it"))
        .await
        .expect("spawn");
    fixture
        .wait_for_log(|lines| received_prompts(lines).len() == 1)
        .await;

    let (fixture, supervisor) = fixture.crash(supervisor).await;
    fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    supervisor.recover_after_restart().await.expect("recover");
    let lines = fixture
        .wait_for_log(|lines| received_prompts(lines).len() == 2)
        .await;
    for prompt in received_prompts(&lines) {
        assert_eq!(
            prompt.matches("- write the tests first\n").count(),
            1,
            "{prompt}"
        );
    }
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn directions_go_to_the_cloud_with_the_task() {
    let fixture = Fixture::new(&json!([])).await;
    add_direction(&fixture, "write the tests first").await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "build it").await;

    let prompts = received_prompts(&fixture.log_lines());
    assert!(
        prompts[0].starts_with("You work in Devin's cloud on repo owner/repo;"),
        "{}",
        prompts[0]
    );
    assert_eq!(prompts[0].matches("- write the tests first\n").count(), 1);
    fixture.stop(supervisor).await;
}

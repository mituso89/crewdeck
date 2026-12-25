use crate::support::{Fixture, base_script, immediate_turn, next_event, wait_for_death};
use crewdeck_crew::{CrewEvent, Error, ReviewSpawn};
use crewdeck_types::{AgentKind, AgentSessionId, ReviewRequest, SessionState, TaskState};
use serde_json::{Value, json};

const NEW_OPUS: &str = "claude-opus-5-6";

fn claude_script(turns: &Value) -> Value {
    let mut script = base_script(turns);
    script["configOptions"] = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"default",
        "options":[
            {"value":"default","name":"Default"},
            {"value":"opus","name":"Opus"},
            {"value":"sonnet","name":"Sonnet"}
        ]
    }]);
    script["resolvedModels"] = json!({
        "opus":"claude-opus-5-5",
        "sonnet":"claude-sonnet-5-5",
    });
    script
}

fn refused_turn(kind: &str, message: &str) -> Value {
    json!({
        "steps":[],
        "error":{"code":-32603,"message":message,"data":{"errorKind":kind}}
    })
}

async fn claude_fixture(turns: &Value) -> Fixture {
    let fixture = Fixture::new(turns).await;
    fixture.rewrite_script(&claude_script(turns));
    fixture
        .store
        .writer()
        .set_project_crew_agent(fixture.task.project_id, AgentKind::Claude)
        .await
        .expect("crew agent");
    fixture
}

async fn choose(fixture: &Fixture, model: Option<&str>) {
    fixture
        .store
        .writer()
        .set_project_builder_model(fixture.task.project_id, model.map(str::to_owned))
        .await
        .expect("builder model");
}

fn asked_models(fixture: &Fixture) -> Vec<String> {
    fixture
        .log_lines()
        .iter()
        .filter(|line| {
            line["message"]["method"] == "session/set_config_option"
                && line["message"]["params"]["configId"] == "model"
        })
        .filter_map(|line| line["message"]["params"]["value"].as_str())
        .map(str::to_owned)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_builder_runs_on_the_model_of_the_project() {
    for (chosen, asked, recorded, used) in [
        (None, "opus", "opus", "claude-opus-5-5"),
        (Some(NEW_OPUS), NEW_OPUS, NEW_OPUS, NEW_OPUS),
        (Some("sonnet"), "sonnet", "sonnet", "claude-sonnet-5-5"),
    ] {
        let fixture = claude_fixture(&json!([immediate_turn()])).await;
        choose(&fixture, chosen).await;
        let supervisor = fixture.supervisor();
        let session = supervisor
            .spawn(fixture.spawn_request("work"))
            .await
            .expect("spawn");
        fixture.wait_for_crew_empty(session.id).await;

        assert_eq!(session.model, recorded);
        assert_eq!(asked_models(&fixture), [asked]);
        let row = fixture.session_row(session.id);
        assert_eq!(row.model, recorded);
        assert_eq!(row.used_model.as_deref(), Some(used));
        fixture.stop(supervisor).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_claude_model_does_not_reach_a_devin_builder() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    choose(&fixture, Some(NEW_OPUS)).await;
    let supervisor = fixture.supervisor();
    supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let log = serde_json::to_string(&fixture.log_lines()).expect("log");
    assert!(!log.contains(NEW_OPUS), "{log}");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_builder_keeps_its_model_after_the_setting_changes() {
    let turns = json!([immediate_turn()]);
    let fixture = claude_fixture(&turns).await;
    let mut script = claude_script(&turns);
    script["configOptions"][0]["options"] = json!([{"value":"opus","name":"Opus"}]);
    fixture.rewrite_script(&script);
    choose(&fixture, Some(NEW_OPUS)).await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    fixture.wait_for_crew_empty(session.id).await;
    choose(&fixture, None).await;

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let results = supervisor.resume_all().await.expect("resume all");

    assert_eq!(results.len(), 1);
    assert_eq!(asked_models(&fixture), [NEW_OPUS, NEW_OPUS]);
    assert_eq!(fixture.session_row(session.id).model, NEW_OPUS);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_refused_at_the_start_records_nothing_and_names_the_way_back() {
    let turns = json!([immediate_turn()]);
    let fixture = claude_fixture(&turns).await;
    let mut script = claude_script(&turns);
    script["refusedModels"] = json!({NEW_OPUS:{
        "code":-32603,
        "message":"Internal error",
        "data":{"details":"API error: 403 Your account does not have access to this model"}
    }});
    fixture.rewrite_script(&script);
    choose(&fixture, Some(NEW_OPUS)).await;
    let supervisor = fixture.supervisor();

    let error = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect_err("refused model");

    assert!(
        matches!(error, Error::BuilderModelRefused { .. }),
        "{error}"
    );
    let text = error.to_string();
    for part in [
        NEW_OPUS,
        "does not have access",
        "no crewmate was started",
        "Automatic",
        "Settings > Projects",
        "crewdeck-cli builder-model auto",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let reader = fixture.store.reader().expect("reader");
    assert!(
        reader
            .sessions(fixture.task.id)
            .expect("sessions")
            .is_empty()
    );
    assert_eq!(
        crate::support::task_state(&fixture.store, fixture.task.id),
        TaskState::Queued
    );

    choose(&fixture, None).await;
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn on automatic");
    assert_eq!(session.model, "opus");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_refused_in_a_turn_keeps_the_message_for_the_next_model() {
    for (kind, message) in [
        (
            "model_not_found",
            "There's an issue with the selected model (claude-opus-5-6).",
        ),
        (
            "authentication_failed",
            "Failed to authenticate. API Error: 403 no access",
        ),
    ] {
        let fixture = claude_fixture(&json!([refused_turn(kind, message)])).await;
        choose(&fixture, Some(NEW_OPUS)).await;
        let supervisor = fixture.supervisor();
        let mut events = supervisor.subscribe();
        let session = supervisor
            .spawn(fixture.spawn_request("work"))
            .await
            .expect("spawn");

        for _ in 0..4 {
            let reason = wait_for_death(&mut events, session.id).await;
            for part in [NEW_OPUS, message, "message is kept", "Automatic"] {
                assert!(reason.contains(part), "{part}: {reason}");
            }
            assert!(!reason.contains(".."), "{reason}");
            let waiting = fixture.crew_messages(session.id);
            assert_eq!(waiting.len(), 1);
            assert!(waiting[0].delivery_attempts <= 1, "{waiting:?}");
            assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
            supervisor.recover(session.id).await.expect("recover");
        }
        wait_for_death(&mut events, session.id).await;

        fixture.rewrite_script(&claude_script(&json!([immediate_turn()])));
        choose(&fixture, None).await;
        let recovered = supervisor.recover(session.id).await.expect("recover");
        assert_eq!(recovered.model, "opus");
        fixture.wait_for_crew_empty(session.id).await;

        let row = fixture.session_row(session.id);
        assert_eq!(row.state, SessionState::Active);
        assert_eq!(row.model, "opus");
        assert_eq!(row.used_model.as_deref(), Some("claude-opus-5-5"));
        fixture.stop(supervisor).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_sign_in_failures_are_not_blamed_on_the_model() {
    let fixture = claude_fixture(&json!([refused_turn(
        "authentication_failed",
        "Failed to authenticate. API Error: 401 bad key"
    )]))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    loop {
        if let CrewEvent::TurnFailed { error, .. } = next_event(&mut events).await {
            assert!(error.contains("401 bad key"), "{error}");
            break;
        }
    }
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    fixture.stop(supervisor).await;
}

async fn built_with(fixture: &Fixture, model: &str) {
    let writer = fixture.store.writer();
    writer
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    let builder = AgentSessionId::new();
    writer
        .record_session(
            crewdeck_store::NewAgentSession {
                id: builder,
                task_id: fixture.task.id,
                agent: AgentKind::Claude,
                model: Some("opus".to_owned()),
                mode: None,
                acp_session_id: "builder".to_owned(),
                worktree_path: None,
                role: crewdeck_types::SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .expect("builder session");
    writer
        .record_session_model_identity(builder, model)
        .await
        .expect("builder identity");
}

fn review(fixture: &Fixture, builder_model: &str, reviewer_model: &str) -> ReviewSpawn {
    let session_id = AgentSessionId::new();
    let worktrees = fixture.dir.path().join("worktrees");
    let reviews = worktrees.join("reviews");
    std::fs::create_dir_all(&reviews).expect("reviews dir");
    std::fs::write(reviews.join(format!("{session_id}.diff")), "diff\n").expect("review diff");
    let repo = fixture.dir.path().join("repo");
    let head = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git rev-parse");
    ReviewSpawn {
        session_id,
        task_id: fixture.task.id,
        reviewer_agent: AgentKind::Claude,
        request: ReviewRequest {
            head: String::from_utf8(head.stdout)
                .expect("head utf8")
                .trim()
                .to_owned(),
            base: "main".to_owned(),
            builder_model: Some(builder_model.to_owned()),
            reviewer_model: reviewer_model.to_owned(),
            asked_model: None,
        },
        prompt: "review this".to_owned(),
        diff_guard: crewdeck_git::Git::new(repo, worktrees)
            .review_diff_guard(&session_id.to_string())
            .expect("review diff guard"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_that_claude_moves_to_the_builder_model_is_stopped() {
    let turns = json!([{
        "steps":[
            {"type":"answeringModel","model":"claude-opus-5-5"},
            {"type":"waitForCancel"}
        ],
        "response":{"stopReason":"cancelled","usage":null}
    }]);
    let fixture = claude_fixture(&turns).await;
    built_with(&fixture, "claude-opus-5-5").await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();

    let reviewer = supervisor
        .spawn_reviewer(review(&fixture, "claude-opus-5-5", NEW_OPUS))
        .await
        .expect("reviewer");
    assert_eq!(reviewer.model, NEW_OPUS);
    let reason = wait_for_death(&mut events, reviewer.id).await;

    assert!(
        reason.contains("ran on claude-opus-5-5, the model that built the work"),
        "{reason}"
    );
    assert_eq!(
        fixture.session_row(reviewer.id).used_model.as_deref(),
        Some("claude-opus-5-5")
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_that_built_an_earlier_part_cannot_review() {
    let fixture = claude_fixture(&json!([immediate_turn()])).await;
    built_with(&fixture, "claude-opus-5-5").await;
    let builder = fixture
        .store
        .reader()
        .expect("reader")
        .sessions(fixture.task.id)
        .expect("sessions")
        .remove(0);
    fixture
        .store
        .writer()
        .record_session_model_identity(builder.id, NEW_OPUS)
        .await
        .expect("later identity");
    let supervisor = fixture.supervisor();

    let error = supervisor
        .spawn_reviewer(review(&fixture, NEW_OPUS, "claude-opus-5-5"))
        .await
        .expect_err("earlier builder model");

    assert!(
        matches!(error, Error::ReviewerModelIsBuilder { ref model } if model == "claude-opus-5-5"),
        "{error}"
    );
    fixture.stop(supervisor).await;
}

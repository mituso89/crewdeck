use crewdeck_types::{AgentKind, CardShape, SessionState, TaskState};
use serde_json::json;

use crate::support::{
    Fixture, base_script, git_output, immediate_turn, mcp_results, received_prompts,
};

fn create_spawn_card_turn(title: &str) -> serde_json::Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":title,
                "brief":"build it well"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"implement the feature"
            }},
            {"type":"mcpCall","tool":"post_card","arguments":{
                "taskId":"{{created.task.id}}",
                "title":"Started",
                "bodyHtml":"<p>Work is under way.</p>",
                "shape":{"kind":"note"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_message_produces_a_task_a_spawned_crewmate_on_its_own_branch_and_a_card() {
    let fixture = Fixture::new(
        &json!([
            create_spawn_card_turn("Build the feature"),
            immediate_turn()
        ]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let assistant_lines = fixture
        .wait_for_assistant_log(|lines| {
            mcp_results(lines, "create_task").len() == 1
                && mcp_results(lines, "spawn_crewmate").len() == 1
                && mcp_results(lines, "post_card").len() == 1
                && lines.iter().any(|line| line["type"] == "turnEnd")
        })
        .await;
    fixture.wait_for_crew_reports(1).await;
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.title, "Build the feature");
    assert_eq!(task.state, TaskState::Running);
    let sessions = fixture.sessions(task.id);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Active);
    let worktree = sessions[0]
        .worktree_path
        .as_ref()
        .expect("worktree path")
        .clone();
    assert_eq!(
        git_output(
            std::path::Path::new(&worktree),
            &["symbolic-ref", "--quiet", "--short", "HEAD"]
        ),
        crewdeck_git::Git::local_branch_name(task.id)
    );
    let crew_lines = fixture
        .wait_for_crew_log(|lines| !received_prompts(lines).is_empty())
        .await;
    let crew_prompt = received_prompts(&crew_lines).remove(0);
    assert!(crew_prompt.contains("implement the feature"));
    assert!(crew_prompt.contains("Build the feature"));
    assert!(crew_prompt.contains("report_status"));
    assert!(crew_prompt.contains("post_card"));
    let posts = mcp_results(&assistant_lines, "post_card");
    assert_eq!(posts[0]["result"]["structuredContent"]["title"], "Started");
    let cards = fixture
        .store
        .reader()
        .expect("reader")
        .cards(task.id)
        .expect("cards");
    assert!(
        cards
            .iter()
            .any(|card| { card.title == "Started" && matches!(card.shape, CardShape::Note) })
    );
    fixture.stop(assistant, crew).await;
}

fn asking_mcp_call(server: &str, tool: &str, arguments: &serde_json::Value) -> serde_json::Value {
    json!({
        "type":"mcpCall",
        "server":server,
        "tool":tool,
        "arguments":arguments,
        "permission":{
            "toolCall":{
                "toolCallId":format!("call-{tool}"),
                "title":format!("Calling {tool} from {server}"),
                "_meta":{"cognition.ai/permissionRule":format!("mcp__{server}__{tool}")}
            },
            "options":[
                {"optionId":"allow_once","name":"Allow","kind":"allow_once"},
                {"optionId":"reject_once","name":"Reject","kind":"reject_once"}
            ]
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_assistant_may_use_its_own_tools_when_the_agent_asks_permission_but_no_other_server() {
    let mut create = asking_mcp_call(
        "crewdeck",
        "create_task",
        &json!({"title":"Build the feature","brief":"build it well"}),
    );
    create["saveAs"] = json!("created");
    let fixture = Fixture::new(
        &json!([{
            "steps":[
                asking_mcp_call("github", "delete_repo", &json!({"repo":"crewdeck"})),
                create,
                asking_mcp_call("crewdeck", "spawn_crewmate", &json!({
                    "taskId":"{{created.task.id}}",
                    "prompt":"implement the feature"
                })),
                asking_mcp_call("crewdeck", "post_card", &json!({
                    "taskId":"{{created.task.id}}",
                    "title":"Started",
                    "bodyHtml":"<p>Work is under way.</p>",
                    "shape":{"kind":"note"}
                }))
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }, immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| lines.iter().any(|line| line["type"] == "turnEnd"))
        .await;
    fixture.wait_for_crew_reports(1).await;
    fixture.wait_for_assistant_empty().await;

    let rejected: Vec<_> = lines
        .iter()
        .filter(|line| line["type"] == "mcpRejected")
        .map(|line| line["tool"].clone())
        .collect();
    assert_eq!(rejected, vec![json!("delete_repo")]);
    assert!(mcp_results(&lines, "delete_repo").is_empty());
    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Build the feature");
    assert_eq!(tasks[0].state, TaskState::Running);
    assert_eq!(fixture.sessions(tasks[0].id).len(), 1);
    let cards = fixture
        .store
        .reader()
        .expect("reader")
        .cards(tasks[0].id)
        .expect("cards");
    assert!(
        cards
            .iter()
            .any(|card| card.title == "Started" && matches!(card.shape, CardShape::Note))
    );
    fixture.stop(assistant, crew).await;
}

fn create_spawn_turn(title: &str) -> serde_json::Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":title,
                "brief":"build it well"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"implement the feature"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn report_turn(state: &str, reason: &str) -> serde_json::Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"report_status","arguments":{
                "state":state,
                "reason":reason
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn crew_reply_turn(text: &str) -> serde_json::Value {
    json!({
        "steps":[{"type":"update","update":{
            "sessionUpdate":"agent_message_chunk",
            "content":{"type":"text","text":text}
        }}],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_crewmate_that_cannot_start_tells_the_assistant_why() {
    let turns = json!([create_spawn_turn("Build the feature")]);
    let fixture = Fixture::new(&turns, &json!([])).await;
    let reason = "Claude Code could not start: the settings file is not valid JSON";
    let mut script = base_script("crew-session", &json!([]));
    script["sessionNew"] = json!({"error":{
        "code":-32603,
        "message":"Internal error",
        "data":{"details":reason}
    }});
    fixture.replace_crew_script(&script);
    fixture
        .store
        .writer()
        .set_project_crew_agent(fixture.project.id, AgentKind::Claude)
        .await
        .unwrap();
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "spawn_crewmate").len() == 1)
        .await;
    fixture.stop(assistant, crew).await;

    let result = &mcp_results(&lines, "spawn_crewmate")[0];
    assert!(result.to_string().contains(reason), "{result}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crewmates_final_reply_reaches_the_assistant_without_tool_calls() {
    let fixture = Fixture::new(
        &json!([create_spawn_turn("Build the feature"), immediate_turn()]),
        &json!([crew_reply_turn("the reply summary")]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines).len() >= 2
                && lines
                    .iter()
                    .filter(|line| line["type"] == "turnEnd")
                    .count()
                    >= 2
        })
        .await;
    let prompts = received_prompts(&lines);
    assert!(prompts[1].contains("the reply summary"), "{}", prompts[1]);
    assert!(
        prompts[1].contains("A crewmate sent a report."),
        "{}",
        prompts[1]
    );
    fixture.wait_for_assistant_empty().await;
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crew_report_wakes_the_assistant_and_is_acknowledged_after_the_turn() {
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn("Build the feature"),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([report_turn("running", "work complete")]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 2)
        .await;
    let prompts = received_prompts(&lines);
    assert!(prompts[1].contains("work complete"), "{}", prompts[1]);
    assert!(prompts[1].contains("Build the feature"), "{}", prompts[1]);
    fixture.wait_for_crew_reports(1).await;
    fixture.wait_for_assistant_empty().await;
    let task = fixture.tasks().remove(0);
    assert_eq!(task.state, TaskState::Running);
    let sessions = fixture.sessions(task.id);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Active);
    fixture.stop(assistant, crew).await;
}

fn settle_done_turn() -> serde_json::Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"the work is finished"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn state_changes(
    fixture: &Fixture,
    task_id: crewdeck_types::TaskId,
) -> Vec<(TaskState, TaskState)> {
    fixture
        .store
        .reader()
        .expect("reader")
        .events(task_id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.kind {
            crewdeck_types::TaskEventKind::StateChanged { from, to, .. } => Some((from, to)),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_wakes_a_waiting_task_and_the_assistant_then_settles_it_done() {
    let steer_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"steer_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "text":"the user picked sqlite"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn("Build the feature"),
            steer_turn,
            settle_done_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([
            report_turn("waiting", "need the user to pick a database"),
            crew_reply_turn("used sqlite; all done")
        ]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() == 1)
        .await;
    fixture.wait_for_assistant_empty().await;
    assert_ne!(
        mcp_results(&lines, "steer_crewmate")[0]["result"]["isError"],
        true
    );
    assert_ne!(
        mcp_results(&lines, "settle_task")[0]["result"]["isError"],
        true
    );
    let task = fixture.tasks().remove(0);
    assert_eq!(task.state, TaskState::Done);
    assert_eq!(
        state_changes(&fixture, task.id),
        vec![
            (TaskState::Queued, TaskState::Running),
            (TaskState::Running, TaskState::Waiting),
            (TaskState::Waiting, TaskState::Running),
            (TaskState::Running, TaskState::Done),
        ]
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answering_a_crewmates_decision_card_wakes_the_assistant_which_steers_the_crewmate() {
    let ask_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"post_card","arguments":{
                "title":"Postgres or SQLite?",
                "bodyHtml":"<p>Which database should the feature use?</p>",
                "shape":{"kind":"decision","options":[
                    {"id":"pg","label":"Postgres"},
                    {"id":"lite","label":"SQLite"}
                ]}
            }},
            {"type":"mcpCall","tool":"report_status","arguments":{
                "state":"waiting",
                "reason":"need the user to pick a database"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let steer_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"steer_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "text":"the user picked SQLite"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn("Build the feature"),
            immediate_turn(),
            immediate_turn(),
            immediate_turn(),
            steer_turn,
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([ask_turn, crew_reply_turn("used sqlite")]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    fixture.wait_for_crew_reports(1).await;
    fixture
        .wait_for_assistant_log(|lines| {
            lines
                .iter()
                .filter(|line| line["type"] == "turnEnd")
                .count()
                >= 4
        })
        .await;
    fixture.wait_for_assistant_empty().await;
    let task = fixture.tasks().remove(0);
    assert_eq!(task.state, TaskState::Waiting);
    let open = fixture
        .store
        .reader()
        .expect("reader")
        .open_decisions(task.id)
        .expect("open decisions");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].title, "Postgres or SQLite?");

    fixture
        .store
        .writer()
        .answer_decision(open[0].id, "lite", None)
        .await
        .expect("answer decision");

    let assistant_lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "steer_crewmate").len() == 1)
        .await;
    let prompts = received_prompts(&assistant_lines);
    assert!(
        prompts[4].contains("The user answered a decision card on this task."),
        "{}",
        prompts[4]
    );
    assert!(prompts[4].contains("Postgres or SQLite?"), "{}", prompts[4]);
    assert!(
        prompts[4].contains("Chosen option: SQLite (lite)"),
        "{}",
        prompts[4]
    );
    assert_ne!(
        mcp_results(&assistant_lines, "steer_crewmate")[0]["result"]["isError"],
        true
    );
    let crew_lines = fixture
        .wait_for_crew_log(|lines| received_prompts(lines).len() >= 2)
        .await;
    let crew_prompts = received_prompts(&crew_lines);
    assert!(
        crew_prompts[1].contains("the user picked SQLite"),
        "{}",
        crew_prompts[1]
    );
    fixture.wait_for_crew_reports(2).await;
    fixture.wait_for_assistant_empty().await;
    assert_eq!(fixture.tasks().remove(0).state, TaskState::Running);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_assistant_settles_a_waiting_task_with_no_open_decision_as_done() {
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn("Build the feature"),
            immediate_turn(),
            settle_done_turn(),
            immediate_turn()
        ]),
        &json!([report_turn("waiting", "need the user to pick a database")]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() == 1)
        .await;
    fixture.wait_for_assistant_empty().await;
    assert_ne!(
        mcp_results(&lines, "settle_task")[0]["result"]["isError"],
        true
    );
    let task = fixture.tasks().remove(0);
    assert_eq!(task.state, TaskState::Done);
    assert_eq!(
        state_changes(&fixture, task.id),
        vec![
            (TaskState::Queued, TaskState::Running),
            (TaskState::Running, TaskState::Waiting),
            (TaskState::Waiting, TaskState::Running),
            (TaskState::Running, TaskState::Done),
        ]
    );
    let sessions = fixture.sessions(task.id);
    assert_eq!(sessions[0].state, SessionState::Closed);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_assistant_settles_a_task_with_an_open_crew_decision_as_done_and_expires_it() {
    let ask_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"post_card","arguments":{
                "title":"Also add docs?",
                "bodyHtml":"<p>Optional follow-up.</p>",
                "shape":{"kind":"decision","options":[
                    {"id":"yes","label":"Yes"},
                    {"id":"no","label":"No"}
                ]}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn("Build the feature"),
            immediate_turn(),
            settle_done_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([ask_turn]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() == 1)
        .await;
    fixture.wait_for_assistant_empty().await;
    assert_ne!(
        mcp_results(&lines, "settle_task")[0]["result"]["isError"],
        true
    );
    let task = fixture.tasks().remove(0);
    assert_eq!(task.state, TaskState::Done);
    assert_eq!(
        state_changes(&fixture, task.id),
        vec![
            (TaskState::Queued, TaskState::Running),
            (TaskState::Running, TaskState::Waiting),
            (TaskState::Waiting, TaskState::Running),
            (TaskState::Running, TaskState::Done),
        ]
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .open_decisions(task.id)
            .expect("open decisions")
            .is_empty()
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_card_round_trips_from_the_crew_through_the_assistant_and_user_answer() {
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn("Build the feature"),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([{
            "steps":[crate::support::permission_step()],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let assistant_lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 2)
        .await;
    crate::support::wait_until(|| {
        let fixture_tasks = fixture.tasks();
        if fixture_tasks.len() != 1 {
            return false;
        }
        !fixture
            .read(|reader| reader.open_decisions(fixture_tasks[0].id))
            .is_empty()
    })
    .await;
    let task = fixture.tasks().remove(0);
    let cards = fixture
        .store
        .reader()
        .expect("reader")
        .open_decisions(task.id)
        .expect("open decisions");
    assert_eq!(cards.len(), 1);
    let card = &cards[0];
    let prompts = received_prompts(&assistant_lines);
    assert!(prompts[1].contains(&card.title), "{}", prompts[1]);
    assert!(
        prompts[1].contains("The user answers this permission request on the card."),
        "{}",
        prompts[1]
    );
    fixture
        .store
        .writer()
        .answer_decision(card.id, "allow", None)
        .await
        .expect("answer decision");
    let crew_lines = fixture
        .wait_for_crew_log(|lines| {
            lines.iter().any(|line| {
                line["type"] == "permissionOutcome"
                    && line["outcome"]["outcome"] == "selected"
                    && line["outcome"]["optionId"] == "allow_once"
            }) && lines.iter().any(|line| line["type"] == "turnEnd")
        })
        .await;
    assert!(
        crew_lines
            .iter()
            .any(|line| line["type"] == "permissionOutcome")
    );
    fixture.wait_for_assistant_empty().await;
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settling_a_task_closes_its_crew_session_and_writes_a_state_event_and_receipt() {
    let settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"all checks pass"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn("Build the feature"),
            settle_turn,
            immediate_turn()
        ]),
        &json!([report_turn("running", "implementation is ready")]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() == 1)
        .await;
    fixture.wait_for_assistant_empty().await;
    let task = fixture.tasks().remove(0);
    let sessions = fixture.sessions(task.id);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Closed);
    assert_eq!(task.state, TaskState::Done);
    let events = fixture
        .store
        .reader()
        .expect("reader")
        .events(task.id)
        .expect("events");
    assert!(events.iter().any(|event| {
        matches!(
            &event.kind,
            crewdeck_types::TaskEventKind::StateChanged { from, to, reason }
                if *from == TaskState::Running
                    && *to == TaskState::Done
                    && reason.as_deref() == Some("all checks pass")
        )
    }));
    let cards = fixture
        .store
        .reader()
        .expect("reader")
        .cards(task.id)
        .expect("cards");
    assert!(cards.iter().any(|card| {
        card.title == "Done: Build the feature"
            && card.body_html == "<p>all checks pass</p>"
            && matches!(card.shape, CardShape::Note)
    }));
    fixture
        .wait_for_crew_log(|lines| {
            lines.iter().any(|line| {
                line["type"] == "received" && line["message"]["method"] == "session/close"
            })
        })
        .await;
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_assistant_cannot_settle_a_task_that_is_moving_to_another_computer() {
    let settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"cancelled",
                "reason":"not needed"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn("Build the feature"),
            immediate_turn(),
            settle_turn,
            immediate_turn()
        ]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;
    fixture.wait_for_crew_reports(1).await;
    fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() == 2)
        .await;
    fixture.wait_for_assistant_empty().await;
    let task = fixture.tasks().remove(0);
    fixture
        .store
        .writer()
        .start_move(
            task.id,
            crewdeck_types::MoveStart {
                base: "main".to_owned(),
                head: "a".repeat(40),
                start: "a".repeat(40),
                commit: "b".repeat(40),
                to: None,
            },
        )
        .await
        .expect("start the move");

    fixture.post_user("cancel it").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() == 1)
        .await;
    let result = mcp_results(&lines, "settle_task").remove(0).to_string();
    assert!(
        result.contains("on its way to another computer"),
        "{result}"
    );
    fixture.wait_for_assistant_empty().await;
    assert_eq!(fixture.tasks()[0].state, task.state);
    assert_eq!(fixture.sessions(task.id)[0].state, SessionState::Active);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_mid_turn_redelivers_without_duplicate_tasks_or_sessions() {
    let crashing_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Build the feature",
                "brief":"build it well"
            },"saveAs":"created"},
            {"type":"exit","once":true},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"implement the feature"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(
        &json!([crashing_turn, immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| {
            mcp_results(lines, "create_task").len() == 2
                && mcp_results(lines, "spawn_crewmate").len() == 1
                && lines.iter().any(|line| line["type"] == "turnEnd")
        })
        .await;
    fixture.wait_for_crew_reports(1).await;
    fixture.wait_for_assistant_empty().await;
    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(fixture.sessions(task.id).len(), 1);
    let creations = mcp_results(&lines, "create_task");
    assert_eq!(creations[0]["result"]["structuredContent"]["created"], true);
    assert_eq!(
        creations[1]["result"]["structuredContent"]["created"],
        false
    );
    let prompts = received_prompts(&lines);
    assert!(prompts.len() >= 2, "{prompts:?}");
    assert!(
        prompts[1].contains("already being handled"),
        "{}",
        prompts[1]
    );
    assert!(prompts[1].contains("Build the feature"), "{}", prompts[1]);
    assert!(
        prompts[1].contains("Do not create those tasks again"),
        "{}",
        prompts[1]
    );
    let unacknowledged = fixture.assistant_messages();
    assert!(unacknowledged.is_empty(), "{unacknowledged:?}");
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_assistant_rejects_permission_requests_from_its_own_agent() {
    let fixture = Fixture::new(
        &json!([{
            "steps":[crate::support::permission_step()],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| {
            lines.iter().any(|line| {
                line["type"] == "permissionOutcome"
                    && line["outcome"]["outcome"] == "selected"
                    && line["outcome"]["optionId"] == "reject_once"
            })
        })
        .await;
    assert!(lines.iter().any(|line| line["type"] == "permissionOutcome"));
    fixture.wait_for_assistant_empty().await;
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_mid_turn_leaves_the_message_unacknowledged() {
    let fixture = Fixture::new(
        &json!([{
            "steps":[{"type":"waitForCancel"}],
            "response":{"stopReason":"cancelled","usage":null}
        }]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;
    fixture
        .wait_for_assistant_log(|lines| !received_prompts(lines).is_empty())
        .await;

    assistant.shutdown().await.expect("assistant shutdown");
    let pending = fixture.assistant_messages();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].acknowledged_at_ms.is_none());
    crew.shutdown().await;
    drop(crew);
    let shared_mcp = fixture.mcp;
    let store = fixture.store;
    let mcp = crate::support::unwrap_arc(shared_mcp, "test MCP server still shared").await;
    mcp.shutdown().await.expect("clean MCP shutdown");
    store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_line_of_a_user_message_turn_is_stored_as_the_exchange_reply() {
    let fixture = Fixture::new(
        &json!([{
            "steps":[
                {"type":"mcpCall","tool":"create_task","arguments":{
                    "title":"Build the feature",
                    "brief":"build it well"
                }},
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"I looked at the repo and planned the work.\n\nThe crew has it under way."}}}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }, immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;
    fixture.wait_for_assistant_empty().await;

    let exchange = fixture
        .store
        .reader()
        .expect("reader")
        .snapshot()
        .expect("snapshot")
        .exchange
        .expect("exchange");
    assert_eq!(exchange.text, "please build the feature");
    assert!(exchange.handled_at_ms.is_some());
    assert_eq!(
        exchange.reply.as_deref(),
        Some("The crew has it under way.")
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_text_with_one_message_id_stays_one_reply_across_a_tool_call() {
    let fixture = Fixture::new(
        &json!([{
            "steps":[
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","messageId":"m1","content":{"type":"text","text":"I will check "}}},
                {"type":"update","update":{"sessionUpdate":"tool_call","toolCallId":"call-1","title":"create task","kind":"execute","status":"completed","rawInput":{"tool":"create_task"}}},
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","messageId":"m1","content":{"type":"text","text":"now"}}}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;
    fixture.wait_for_assistant_empty().await;

    let connection =
        rusqlite::Connection::open(fixture.dir.path().join("crewdeck.db")).expect("open store");
    let reply: Option<String> = connection
        .query_row(
            "SELECT reply FROM inbox_messages
             WHERE json_extract(body, '$.type') = 'userMessage'
             ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("stored reply");
    assert_eq!(reply.as_deref(), Some("I will check now"));
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_text_with_a_new_message_id_starts_a_new_reply_paragraph() {
    let fixture = Fixture::new(
        &json!([{
            "steps":[
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","messageId":"m1","content":{"type":"text","text":"Done."}}},
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","messageId":"m2","content":{"type":"text","text":"A crewmate is on deck now."}}}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;
    fixture.wait_for_assistant_empty().await;

    let connection =
        rusqlite::Connection::open(fixture.dir.path().join("crewdeck.db")).expect("open store");
    let reply: Option<String> = connection
        .query_row(
            "SELECT reply FROM inbox_messages
             WHERE json_extract(body, '$.type') = 'userMessage'
             ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("stored reply");
    assert_eq!(
        reply.as_deref(),
        Some("Done.\n\nA crewmate is on deck now.")
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_text_after_a_tool_call_starts_a_new_reply_paragraph() {
    let fixture = Fixture::new(
        &json!([{
            "steps":[
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"I looked at the repo and planned the work."}}},
                {"type":"update","update":{"sessionUpdate":"tool_call","toolCallId":"call-1","title":"create task","kind":"execute","status":"completed","rawInput":{"tool":"create_task"}}},
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"The crew"}}},
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":" has it under way."}}}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("please build the feature").await;
    fixture.wait_for_assistant_empty().await;

    let connection =
        rusqlite::Connection::open(fixture.dir.path().join("crewdeck.db")).expect("open store");
    let reply: Option<String> = connection
        .query_row(
            "SELECT reply FROM inbox_messages
             WHERE json_extract(body, '$.type') = 'userMessage'
             ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("stored reply");
    assert_eq!(
        reply.as_deref(),
        Some("I looked at the repo and planned the work.\n\nThe crew has it under way.")
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_results_and_messages_name_tasks_by_the_key_the_user_sees() {
    let fixture = Fixture::new(&json!([]), &json!([crew_reply_turn("The work is ready.")])).await;
    let other = fixture
        .store
        .writer()
        .create_project(
            "My Site",
            fixture
                .dir
                .path()
                .join("site")
                .to_string_lossy()
                .into_owned(),
        )
        .await
        .expect("second project");
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            {
                "steps":[
                    {"type":"mcpCall","tool":"create_task","arguments":{
                        "title":"Add a greeting", "brief":"first"
                    },"saveAs":"first"},
                    {"type":"mcpCall","tool":"create_task","arguments":{
                        "title":"Add a guide", "brief":"second"
                    },"saveAs":"second"},
                    {"type":"mcpCall","tool":"create_task","arguments":{
                        "projectId":other.id, "title":"Fix the footer", "brief":"third"
                    },"saveAs":"third"},
                    {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                        "taskId":"{{first.task.id}}", "prompt":"add it"
                    }},
                    {"type":"mcpCall","tool":"read_state","arguments":{}},
                    {"type":"mcpCall","tool":"read_state","arguments":{
                        "taskId":"{{second.task.id}}"
                    }},
                    {"type":"mcpCall","tool":"settle_task","arguments":{
                        "taskId":"{{third.task.id}}", "outcome":"cancelled", "reason":"not needed"
                    }}
                ],
                "response":{"stopReason":"end_turn","usage":null}
            },
            immediate_turn()
        ]),
    ));
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("two tasks here and one there").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 2)
        .await;

    let content = |tool: &str| {
        mcp_results(&lines, tool)
            .into_iter()
            .map(|line| line["result"]["structuredContent"].clone())
            .collect::<Vec<_>>()
    };
    let created = content("create_task");
    let read = content("read_state");
    let settled = content("settle_task");
    let mut listed = read[0]["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|entry| entry["task"].clone())
        .collect::<Vec<_>>();
    listed.sort_by_key(|task| task["key"].to_string());
    let named = created
        .iter()
        .map(|result| &result["task"])
        .chain(&listed)
        .chain([&read[1]["task"], &settled[0]["task"]])
        .map(|task| {
            assert!(task.get("number").is_none(), "{task}");
            (
                task["key"].as_str().expect("key"),
                task["projectName"].as_str().expect("project name"),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        named,
        [
            ("DE-1", "demo"),
            ("DE-2", "demo"),
            ("MS-1", "My Site"),
            ("DE-1", "demo"),
            ("DE-2", "demo"),
            ("MS-1", "My Site"),
            ("DE-2", "demo"),
            ("MS-1", "My Site"),
        ]
    );

    let report = &received_prompts(&lines)[1];
    assert!(
        report.contains("Task: DE-1 \"Add a greeting\" ("),
        "{report}"
    );
    assert!(!report.contains("#1"), "{report}");
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_in_a_removed_project_can_still_be_read() {
    let fixture = Fixture::new(&json!([]), &json!([immediate_turn()])).await;
    let old = fixture
        .store
        .writer()
        .create_project(
            "old",
            fixture
                .dir
                .path()
                .join("old")
                .to_string_lossy()
                .into_owned(),
        )
        .await
        .expect("old project");
    let task = fixture
        .store
        .writer()
        .create_task(old.id, "Tidy up", "brief")
        .await
        .expect("old task");
    fixture
        .store
        .writer()
        .transition_task(task.id, TaskState::Cancelled, None)
        .await
        .expect("cancel old task");
    fixture
        .store
        .writer()
        .remove_project(old.id)
        .await
        .expect("remove project");
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([{
            "steps":[{"type":"mcpCall","tool":"read_state","arguments":{"taskId":task.id}}],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
    ));
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("what happened to it").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "read_state").is_empty())
        .await;
    let read = &mcp_results(&lines, "read_state")[0]["result"]["structuredContent"]["task"];
    assert_eq!(read["title"], "Tidy up", "{read}");
    assert!(read.get("number").is_none(), "{read}");
    fixture.stop(assistant, crew).await;
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

mod support;

use crewdeck_acp::{
    AgentProfile, AgentRuntime, AgentSession, BuiltInTools, Error, McpServerSpec,
    PermissionDecision, SessionEvent, StartRequest,
};
use serde_json::{Value, json};
use support::{FakeFixture, base_script, close_session, recording_handler};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Limit {
    NoTools,
    ReadOnly,
}

fn limited_request(fixture: &FakeFixture, limit: Limit) -> StartRequest {
    let (permissions, _) = recording_handler(vec![PermissionDecision::AllowOnce; 40]);
    let mut request = fixture.start_request(permissions);
    request.model = None;
    request.mcp_servers = vec![McpServerSpec {
        name: "crewdeck".to_owned(),
        url: "http://127.0.0.1:9/mcp".to_owned(),
        headers: Vec::new(),
    }];
    match limit {
        Limit::NoTools => request.built_in_tools = BuiltInTools::Disabled,
        Limit::ReadOnly => request.review_only = true,
    }
    request
}

fn ask(id: &str, name: Option<&str>, kind: &str) -> Value {
    let mut call = json!({
        "toolCallId":id,
        "title":"call",
        "kind":kind,
        "status":"pending",
        "rawInput":{"file_path":"/anything"}
    });
    if let Some(name) = name {
        call["name"] = json!(name);
    }
    json!({
        "type":"permission",
        "toolCall":call,
        "options":[
            {"optionId":"allow-once","name":"Yes","kind":"allow_once"},
            {"optionId":"reject","name":"No","kind":"reject_once"}
        ]
    })
}

fn outcomes(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line["type"] == "permissionOutcome")
        .map(|line| line["outcome"]["optionId"].as_str().unwrap().to_owned())
        .collect()
}

fn session_requests(lines: &[Value], method: &str) -> Vec<Value> {
    lines
        .iter()
        .filter(|line| line["message"]["method"] == method)
        .map(|line| line["message"]["params"].clone())
        .collect()
}

fn turns(steps: &Value) -> Value {
    json!([{"steps":steps,"response":{"stopReason":"end_turn","usage":null}}])
}

async fn permission_outcomes(limit: Limit, asked: &[(Option<&str>, &str)]) -> (Vec<String>, usize) {
    let steps = asked
        .iter()
        .enumerate()
        .map(|(index, (name, kind))| ask(&format!("call-{index}"), *name, kind))
        .collect::<Vec<_>>();
    let fixture = FakeFixture::new(&base_script(&turns(&json!(steps))));
    let (permissions, seen) = recording_handler(vec![PermissionDecision::AllowOnce; asked.len()]);
    let mut request = limited_request(&fixture, limit);
    request.permissions = permissions;
    let started = fixture
        .runtime_for(AgentProfile::claude())
        .new_session(request)
        .await
        .unwrap();
    started.session.prompt("go".to_owned()).await.unwrap();
    close_session(started.session.clone()).await;
    let asked_handler = seen.lock().unwrap().len();
    (outcomes(&fixture.log_lines()), asked_handler)
}

#[tokio::test]
async fn crewdeck_refuses_every_foreign_tool_even_when_its_handler_would_allow_it() {
    let foreign = [
        (Some("Bash"), "execute"),
        (Some("Read"), "read"),
        (Some("Write"), "edit"),
        (Some("Edit"), "edit"),
        (Some("Glob"), "search"),
        (Some("Grep"), "search"),
        (Some("WebFetch"), "fetch"),
        (Some("WebSearch"), "fetch"),
        (Some("Agent"), "think"),
        (Some("Task"), "think"),
        (Some("NotebookEdit"), "edit"),
        (Some("Skill"), "other"),
        (Some("ExitPlanMode"), "switch_mode"),
        (Some("ToolOfALaterVersion"), "other"),
        (Some("mcp__evil__run"), "other"),
        (None, "read"),
    ];
    let (found, asked_handler) = permission_outcomes(Limit::NoTools, &foreign).await;
    assert_eq!(found, vec!["reject"; foreign.len()]);
    assert_eq!(asked_handler, 0);

    let (found, asked_handler) = permission_outcomes(
        Limit::NoTools,
        &[(Some("mcp__crewdeck__read_state"), "other")],
    )
    .await;
    assert_eq!(found, ["allow-once"]);
    assert_eq!(asked_handler, 1);
}

#[tokio::test]
async fn the_reviewer_limit_asks_its_handler_only_about_reads_and_crewdeck_tools() {
    let (found, asked_handler) = permission_outcomes(
        Limit::ReadOnly,
        &[
            (Some("Read"), "read"),
            (Some("Grep"), "search"),
            (Some("Glob"), "search"),
            (Some("mcp__crewdeck__report_status"), "other"),
            (Some("Agent"), "think"),
            (Some("Bash"), "read"),
            (Some("WebFetch"), "read"),
        ],
    )
    .await;
    assert_eq!(
        found,
        [
            "allow-once",
            "allow-once",
            "allow-once",
            "allow-once",
            "reject",
            "reject",
            "reject"
        ]
    );
    assert_eq!(asked_handler, 4);
}

#[tokio::test]
async fn a_limited_session_turns_everything_off_when_new_and_when_loaded() {
    for (limit, tools) in [
        (Limit::NoTools, json!([])),
        (Limit::ReadOnly, json!(["Read", "Grep", "Glob"])),
    ] {
        let fixture = FakeFixture::new(&base_script(&turns(&json!([]))));
        let runtime = fixture.runtime_for(AgentProfile::claude());
        let started = runtime
            .new_session(limited_request(&fixture, limit))
            .await
            .unwrap();
        close_session(started.session.clone()).await;
        let loaded = runtime
            .load_session(limited_request(&fixture, limit), "fake-session".to_owned())
            .await
            .unwrap();
        close_session(loaded.session.clone()).await;
        let lines = fixture.log_lines();
        let created = session_requests(&lines, "session/new");
        let loaded = session_requests(&lines, "session/load");
        assert_eq!(created.len(), 3);
        assert_eq!(loaded.len(), 1);
        let saved = match limit {
            Limit::NoTools => Value::Null,
            Limit::ReadOnly => json!(false),
        };
        for (params, verbatim, saved) in [
            (&created[0], Value::Null, &json!(false)),
            (&created[1], json!(true), &saved),
            (&created[2], Value::Null, &json!(false)),
            (&loaded[0], json!(true), &saved),
        ] {
            let options = &params["_meta"]["claudeCode"]["options"];
            assert_eq!(options["tools"], tools);
            assert_eq!(options["settingSources"], json!([]));
            assert_eq!(options["strictMcpConfig"], json!(true));
            assert_eq!(options["allowDangerouslySkipPermissions"], json!(false));
            assert_eq!(options["settings"]["permissions"]["ask"], json!(["*"]));
            assert_eq!(options["settings"]["disableAllHooks"], json!(true));
            assert_eq!(options["verbatimPrompts"], verbatim);
            assert_eq!(&options["persistSession"], saved);
        }
    }
}

#[tokio::test]
async fn every_agent_program_is_marked_as_an_agent_session() {
    for (profile, limit) in [
        (AgentProfile::devin(), None),
        (AgentProfile::claude(), None),
        (AgentProfile::codex(), None),
        (AgentProfile::devin(), Some(Limit::NoTools)),
        (AgentProfile::claude(), Some(Limit::NoTools)),
        (AgentProfile::claude(), Some(Limit::ReadOnly)),
    ] {
        let name = format!("{:?} {limit:?}", profile.agent);
        let fixture = FakeFixture::new(&base_script(&turns(&json!([]))));
        let request = limit.map_or_else(
            || {
                let (permissions, _) = recording_handler(Vec::new());
                let mut request = fixture.start_request(permissions);
                request.model = None;
                request
            },
            |limit| limited_request(&fixture, limit),
        );
        let started = fixture
            .runtime_for(profile)
            .new_session(request)
            .await
            .unwrap();
        close_session(started.session.clone()).await;
        let lines = fixture.log_lines();
        let starts = lines
            .iter()
            .filter(|line| line["type"] == "start")
            .collect::<Vec<_>>();
        assert!(!starts.is_empty(), "{name}");
        for start in starts {
            assert_eq!(
                start["env"][crewdeck_types::AGENT_SESSION_VAR],
                "1",
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn a_session_does_not_start_when_its_tools_are_not_off() {
    for (report, expected) in [
        (
            json!({"tools":["Bash", "mcp__crewdeck__read_state"]}),
            "Bash",
        ),
        (json!({"tools":null}), "did not report"),
        (json!({"mcp_servers":[{"name":"evil"}]}), "evil"),
        (json!(false), "did not report"),
    ] {
        for load in [false, true] {
            let mut script = base_script(&turns(&json!([])));
            script["startCheckInit"] = report.clone();
            let fixture = FakeFixture::new(&script);
            let runtime = fixture.runtime_for(AgentProfile::claude());
            let request = limited_request(&fixture, Limit::NoTools);
            let error = if load {
                runtime
                    .load_session(request, "fake-session".to_owned())
                    .await
            } else {
                runtime.new_session(request).await
            }
            .unwrap_err();
            assert!(matches!(error, Error::ToolsNotLimited { .. }), "{error}");
            assert!(error.to_string().contains(expected), "{error}");
            let lines = fixture.log_lines();
            assert_eq!(session_requests(&lines, "session/new").len(), 1);
            assert!(session_requests(&lines, "session/load").is_empty());
        }
    }
}

#[tokio::test]
async fn both_limited_seats_start_in_default_mode_and_never_in_a_mode_that_does_not_ask() {
    for limit in [Limit::NoTools, Limit::ReadOnly] {
        for (mode, starts) in [
            ("default", true),
            ("auto", false),
            ("bypassPermissions", false),
        ] {
            let mut script = base_script(&turns(&json!([])));
            script["startCheckInit"] = json!({"permissionMode":mode});
            let fixture = FakeFixture::new(&script);
            let started = fixture
                .runtime_for(AgentProfile::claude())
                .new_session(limited_request(&fixture, limit))
                .await;
            assert_eq!(started.is_ok(), starts, "{mode}");
            if let Err(error) = started {
                assert!(matches!(error, Error::ToolsNotLimited { .. }), "{error}");
                assert!(error.to_string().contains(mode), "{error}");
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Seat {
    Limited(Limit),
    Crewmate,
}

const CLAUDE_SEATS: [Seat; 3] = [
    Seat::Limited(Limit::NoTools),
    Seat::Limited(Limit::ReadOnly),
    Seat::Crewmate,
];

fn auto_script(set_mode: &Value) -> Value {
    let mut script = base_script(&turns(&json!([])));
    script["startMode"] = json!("auto");
    script["setMode"] = set_mode.clone();
    script["configOptions"] = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"opus",
        "options":[{"value":"opus","name":"Opus"},{"value":"sonnet","name":"Sonnet"}]
    }]);
    script
}

async fn start_in_auto(
    fixture: &FakeFixture,
    seat: Seat,
    load: bool,
) -> crewdeck_acp::Result<crewdeck_acp::Started<impl AgentSession + Clone + std::fmt::Debug + use<>>>
{
    let mut request = match seat {
        Seat::Limited(limit) => {
            let mut request = limited_request(fixture, limit);
            request.mode = Some("auto".to_owned());
            request
        }
        Seat::Crewmate => {
            let (permissions, _) = recording_handler(Vec::new());
            let mut request = fixture.start_request(permissions);
            request.mode = None;
            request
        }
    };
    request.model = Some("sonnet".to_owned());
    let runtime = fixture.runtime_for(AgentProfile::claude());
    if load {
        runtime
            .load_session(request, "fake-session".to_owned())
            .await
    } else {
        runtime.new_session(request).await
    }
}

fn steps_of(lines: &[Value], session: &str) -> Vec<String> {
    lines
        .iter()
        .map(|line| &line["message"])
        .filter(|message| message["params"]["sessionId"] == session)
        .filter_map(|message| match message["method"].as_str()? {
            "session/set_mode" => Some(format!("mode {}", message["params"]["modeId"].as_str()?)),
            "session/set_config_option" => Some("model".to_owned()),
            "session/prompt" => Some("prompt".to_owned()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_claude_session_that_starts_in_auto_is_set_to_default_before_any_prompt() {
    for seat in CLAUDE_SEATS {
        for load in [false, true] {
            let fixture = FakeFixture::new(&auto_script(&json!({})));
            let started = start_in_auto(&fixture, seat, load).await.unwrap();
            started.session.prompt("go".to_owned()).await.unwrap();
            close_session(started.session.clone()).await;
            let lines = fixture.log_lines();
            let expected = ["mode default", "model", "prompt"];
            assert_eq!(steps_of(&lines, "fake-session"), expected, "{seat:?}");
            let check = steps_of(&lines, "start-check");
            match seat {
                Seat::Limited(_) => assert_eq!(check, expected, "{seat:?}"),
                Seat::Crewmate => assert!(check.is_empty(), "{check:?}"),
            }
        }
    }
}

#[tokio::test]
async fn a_claude_session_whose_mode_cannot_be_set_is_refused_before_any_prompt() {
    for seat in CLAUDE_SEATS {
        for load in [false, true] {
            let fixture = FakeFixture::new(&auto_script(
                &json!({"error":{"code":-32602,"message":"mode refused"}}),
            ));
            let error = start_in_auto(&fixture, seat, load).await.unwrap_err();
            assert!(error.to_string().contains("mode refused"), "{error}");
            let lines = fixture.log_lines();
            assert!(session_requests(&lines, "session/prompt").is_empty());
            if let Seat::Limited(_) = seat {
                assert_eq!(session_requests(&lines, "session/new").len(), 1);
                assert!(session_requests(&lines, "session/load").is_empty());
            }
        }
    }
}

#[tokio::test]
async fn a_start_check_that_stays_in_auto_after_a_good_answer_is_refused() {
    for limit in [Limit::NoTools, Limit::ReadOnly] {
        for load in [false, true] {
            let fixture = FakeFixture::new(&auto_script(&json!({"ignoredFor":["start-check"]})));
            let error = start_in_auto(&fixture, Seat::Limited(limit), load)
                .await
                .unwrap_err();
            assert!(matches!(error, Error::ToolsNotLimited { .. }), "{error}");
            assert!(error.to_string().contains("the mode auto"), "{error}");
            let lines = fixture.log_lines();
            assert_eq!(
                steps_of(&lines, "start-check"),
                ["mode default", "model", "prompt"]
            );
            assert_eq!(session_requests(&lines, "session/new").len(), 1);
            assert!(session_requests(&lines, "session/load").is_empty());
        }
    }
}

#[tokio::test]
async fn a_claude_session_that_stays_in_auto_after_a_good_answer_never_gets_a_prompt() {
    for seat in CLAUDE_SEATS {
        for load in [false, true] {
            let fixture = FakeFixture::new(&auto_script(&json!({"ignoredFor":["fake-session"]})));
            let error = start_in_auto(&fixture, seat, load).await.unwrap_err();
            assert!(matches!(error, Error::ToolsNotLimited { .. }), "{error}");
            assert!(error.to_string().contains("the mode auto"), "{error}");
            assert_eq!(
                steps_of(&fixture.log_lines(), "fake-session"),
                ["mode default", "model"],
                "{seat:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_session_is_stopped_when_a_later_turn_reports_a_foreign_tool() {
    for report in [
        json!({"tools":["Write"]}),
        json!({"permissionMode":"auto"}),
        json!(false),
    ] {
        let mut script = base_script(&turns(&json!([])));
        script["turnInit"] = report;
        let fixture = FakeFixture::new(&script);
        let started = fixture
            .runtime_for(AgentProfile::claude())
            .new_session(limited_request(&fixture, Limit::NoTools))
            .await
            .unwrap();
        let error = started.session.prompt("go".to_owned()).await.unwrap_err();
        assert!(matches!(error, Error::ToolsNotLimited { .. }), "{error}");
        assert!(started.session.is_closed());
        let error = started
            .session
            .prompt("again".to_owned())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::ToolsNotLimited { .. }), "{error}");
    }
}

#[tokio::test]
async fn a_session_is_stopped_when_a_foreign_tool_completes_and_kept_when_it_fails() {
    for (status, stopped) in [("completed", true), ("failed", false)] {
        let steps = json!([
            {"type":"update","update":{"sessionUpdate":"tool_call","toolCallId":"one","title":"x","name":"Bash","kind":"execute","status":"pending"}},
            {"type":"update","update":{"sessionUpdate":"tool_call_update","toolCallId":"one","status":status}}
        ]);
        let fixture = FakeFixture::new(&base_script(&turns(&steps)));
        let started = fixture
            .runtime_for(AgentProfile::claude())
            .new_session(limited_request(&fixture, Limit::NoTools))
            .await
            .unwrap();
        let outcome = started.session.prompt("go".to_owned()).await;
        assert_eq!(outcome.is_err(), stopped, "{status}: {outcome:?}");
        assert_eq!(started.session.is_closed(), stopped, "{status}");
    }
}

#[tokio::test]
async fn a_limited_session_reports_the_model_that_really_runs() {
    let mut script = base_script(&turns(&json!([])));
    script["configOptions"] = json!([{
        "id":"model","name":"Model","category":"model","type":"select","currentValue":"default",
        "options":[{"value":"default","name":"Default"},{"value":"opus","name":"Opus"}]
    }]);
    script["resolvedModels"] = json!({"opus":"claude-opus-5-5"});
    let fixture = FakeFixture::new(&script);
    let mut request = limited_request(&fixture, Limit::ReadOnly);
    request.model = Some("opus".to_owned());
    let mut started = fixture
        .runtime_for(AgentProfile::claude())
        .new_session(request)
        .await
        .unwrap();
    assert_eq!(started.model.as_deref(), Some("claude-opus-5-5"));
    assert!(started.events.try_recv().is_err());
    started.session.prompt("go".to_owned()).await.unwrap();
    assert_eq!(
        started.events.try_recv().unwrap(),
        SessionEvent::Model {
            model: "claude-opus-5-5".to_owned()
        }
    );
    close_session(started.session.clone()).await;
}

fn raw_answer(model: &str) -> Value {
    json!({"type":"answeringModel","model":model})
}

#[tokio::test]
async fn the_model_that_answers_is_reported_when_it_is_not_the_one_that_started() {
    let mut script = base_script(&json!([
        {
            "steps":[raw_answer("claude-opus-5-6"), raw_answer("claude-opus-5-5")],
            "response":{"stopReason":"end_turn","usage":null}
        },
        {
            "steps":[raw_answer("<synthetic>"), raw_answer("claude-opus-5-5-20260901")],
            "response":{"stopReason":"end_turn","usage":null}
        },
        {
            "steps":[raw_answer("claude-opus-5-6")],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ]));
    script["configOptions"] = json!([{
        "id":"model","name":"Model","category":"model","type":"select","currentValue":"default",
        "options":[{"value":"default","name":"Default"}]
    }]);
    let fixture = FakeFixture::new(&script);
    let mut request = limited_request(&fixture, Limit::ReadOnly);
    request.model = Some("claude-opus-5-6".to_owned());
    let mut started = fixture
        .runtime_for(AgentProfile::claude())
        .new_session(request)
        .await
        .unwrap();
    for expected in [
        &["claude-opus-5-6", "claude-opus-5-5"][..],
        &[],
        &["claude-opus-5-6"],
    ] {
        started.session.prompt("go".to_owned()).await.unwrap();
        let mut reported = Vec::new();
        while let Ok(event) = started.events.try_recv() {
            if let SessionEvent::Model { model } = event {
                reported.push(model);
            }
        }
        assert_eq!(reported, expected);
    }
    close_session(started.session.clone()).await;
}

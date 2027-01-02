use std::path::Path;

use crewdeck_store::{AttachmentFile, CONTENT_KEPT_MS};
use crewdeck_types::{
    Attachment, InboxMessageBody, MESSAGE_MAX_BYTES, SavedStart, TASK_MAX_BYTES, TaskId, TaskState,
};
use serde_json::{Value, json};

use crate::support::{
    Fixture, base_script, git_output, immediate_turn, mcp_results, received_prompts,
};

const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0:~\x9bU\0\0\0\nIDATx\x9cc\xf8\x0f\0\x01\x01\x01\0\xb18\xf6\x14\0\0\0\0IEND\xaeB`\x82";

fn long_text() -> String {
    (0..3_000)
        .map(|line| format!("line {line} \u{e9}\n"))
        .collect()
}

async fn post(fixture: &Fixture, files: Vec<(&str, Vec<u8>)>) -> Vec<Attachment> {
    let files = files
        .into_iter()
        .map(|(name, content)| AttachmentFile {
            name: name.to_owned(),
            content,
        })
        .collect();
    let message = fixture
        .store
        .writer()
        .post_user_message_with_files(fixture.project.id, "fix the page".to_owned(), files)
        .await
        .expect("post");
    let InboxMessageBody::UserMessage { attachments, .. } = message.body else {
        panic!("not a user message")
    };
    attachments
}

fn with_image(mut script: Value, image: bool) -> Value {
    script["initialize"]["image"] = json!(image);
    script
}

fn prompt_parts(lines: &[Value]) -> Vec<Vec<Value>> {
    lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/prompt")
        .filter_map(|line| line["message"]["params"]["prompt"].as_array().cloned())
        .collect()
}

fn create_and_spawn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{"title":"Fix the page","brief":"b"},"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{"taskId":"{{created.task.id}}","prompt":"fix it"}}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crewdeck_brings_the_files_to_the_crewmate_without_the_assistant() {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    fixture.replace_assistant_script(&with_image(
        base_script(
            "assistant-session",
            &json!([create_and_spawn(), immediate_turn()]),
        ),
        false,
    ));
    fixture.replace_crew_script(&with_image(
        base_script("crew-session", &json!([immediate_turn()])),
        true,
    ));
    let (assistant, crew) = fixture.start().await;
    let text = long_text();
    let files = post(
        &fixture,
        vec![
            ("log.txt", text.clone().into_bytes()),
            ("shot.png", PICTURE.to_vec()),
        ],
    )
    .await;
    let crew_lines = fixture
        .wait_for_crew_log(|lines| !received_prompts(lines).is_empty())
        .await;
    let crewmate = &prompt_parts(&crew_lines)[0];
    assert_eq!(crewmate[2]["text"], text);
    assert_eq!(
        crewmate[4]["data"],
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGP4DwABAQEAsTj2FAAAAABJRU5ErkJggg=="
    );

    let assistant_lines = fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "spawn_crewmate").is_empty())
        .await;
    let seen = &prompt_parts(&assistant_lines)[0];
    assert!(seen.iter().all(|part| part["type"] == "text"), "{seen:?}");
    let first = seen[0]["text"].as_str().expect("text");
    assert!(first.contains(&files[0].id.to_string()), "{first}");
    assert_eq!(
        seen[2]["text"],
        text.chars().take(1_000).collect::<String>()
    );
    assert!(
        seen[3]["text"]
            .as_str()
            .is_some_and(|text| text.contains("You cannot see it")),
        "{seen:?}"
    );
    let task = &fixture.tasks()[0];
    assert_eq!(
        fixture
            .store
            .reader()
            .expect("reader")
            .task_attachments(task.id)
            .expect("files"),
        files
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_assistant_reads_a_long_text_in_parts_and_never_a_picture() {
    let fixture = Fixture::new(&json!([immediate_turn()]), &json!([])).await;
    let text = long_text();
    let files = post(
        &fixture,
        vec![
            ("log.txt", text.clone().into_bytes()),
            ("shot.png", PICTURE.to_vec()),
        ],
    )
    .await;
    let read = |id: String, offset: usize| json!({"type":"mcpCall","tool":"read_attachment","arguments":{"attachmentId":id,"offset":offset}});
    let log = files[0].id.to_string();
    let last = text.chars().count() / 8_000 * 8_000;
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([{
            "steps":[read(log.clone(), 0), read(log, last), read(files[1].id.to_string(), 0)],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
    ));
    let (assistant, crew) = fixture.start().await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "read_attachment").len() == 3)
        .await;
    let results = mcp_results(&lines, "read_attachment");
    let part = |index: usize| results[index]["result"]["structuredContent"].clone();
    assert_eq!(
        part(0)["text"],
        text.chars().take(8_000).collect::<String>()
    );
    assert_eq!(part(0)["nextOffset"], 8_000);
    assert_eq!(part(1)["text"], text.chars().skip(last).collect::<String>());
    assert_eq!(part(1)["nextOffset"], Value::Null);
    assert_eq!(results[2]["result"]["isError"], true);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_no_crewmate_got_are_named_again_with_the_next_message() {
    let fixture = Fixture::new(&json!([immediate_turn(), immediate_turn()]), &json!([])).await;
    let (assistant, crew) = fixture.start().await;
    let files = post(&fixture, vec![("notes.txt", b"n".to_vec())]).await;
    fixture.wait_for_assistant_empty().await;
    fixture.post_user("yes, go ahead").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 2)
        .await;
    let second = &received_prompts(&lines)[1];
    assert!(second.contains(&files[0].id.to_string()), "{second}");
    fixture.stop(assistant, crew).await;
}

fn call(tool: &str, arguments: &Value) -> Value {
    json!({"type":"mcpCall","tool":tool,"arguments":arguments})
}

fn refusal(line: &Value) -> String {
    assert_eq!(line["result"]["isError"], true, "{line}");
    line["result"]["content"][0]["text"]
        .as_str()
        .expect("refusal")
        .to_owned()
}

fn turn(steps: &[Value]) -> Value {
    json!({"steps":steps,"response":{"stopReason":"end_turn","usage":null}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crewmate_is_not_started_without_a_file_that_was_removed() {
    let fixture = Fixture::new(&json!([]), &json!([immediate_turn()])).await;
    let writer = fixture.store.writer();
    let files = post(&fixture, vec![("spec.txt", b"spec".to_vec())]).await;
    let message = fixture.assistant_messages().remove(0);
    let (task, _) = writer
        .create_task_from_message(fixture.project.id, "Build it", "b", message.id, None)
        .await
        .expect("task");
    writer
        .acknowledge_inbox_message(message.id)
        .await
        .expect("acknowledge");
    writer
        .transition_task(task.id, TaskState::Cancelled, None)
        .await
        .expect("cancel");
    fixture
        .clock
        .advance_to(crate::support::TEST_START_MS + CONTENT_KEPT_MS);
    post(&fixture, vec![("new.txt", b"new".to_vec())]).await;
    let kept = format!("refs/crewdeck/kept/{}", task.id);
    git_output(
        Path::new(&fixture.project.repo_path),
        &["update-ref", &kept, "HEAD"],
    );
    let head = git_output(
        Path::new(&fixture.project.repo_path),
        &["rev-parse", "HEAD"],
    );
    let (again, _) = writer
        .start_task_again(SavedStart {
            from_task_id: task.id,
            base: "main".to_owned(),
            head: head.trim().to_owned(),
            start: head.trim().to_owned(),
        })
        .await
        .expect("start again");
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            turn(&[
                call("spawn_crewmate", &json!({"taskId":again.id,"prompt":"go"})),
                call(
                    "spawn_crewmate",
                    &json!({"taskId":again.id,"prompt":"go","attachments":[files[0].id]})
                ),
            ]),
            immediate_turn(),
            immediate_turn()
        ]),
    ));
    let (assistant, crew) = fixture.start().await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "spawn_crewmate").len() == 2)
        .await;
    let refusals = mcp_results(&lines, "spawn_crewmate")
        .iter()
        .map(refusal)
        .collect::<Vec<_>>();
    assert_eq!(refusals[0], refusals[1]);
    assert!(
        refusals[0].contains("\"spec.txt\" is no longer stored")
            && refusals[0].contains("Ask the user to attach it again"),
        "{}",
        refusals[0]
    );
    assert!(fixture.sessions(again.id).is_empty());
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_left_out_at_the_start_comes_with_a_later_steer() {
    let fixture = Fixture::new(&json!([]), &json!([immediate_turn(), immediate_turn()])).await;
    let files = post(
        &fixture,
        vec![("a.txt", b"first".to_vec()), ("b.txt", b"second".to_vec())],
    )
    .await;
    let mut create = call("create_task", &json!({"title":"Build it","brief":"b"}));
    create["saveAs"] = json!("created");
    let task = "{{created.task.id}}";
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            turn(&[
                create,
                call(
                    "spawn_crewmate",
                    &json!({"taskId":task,"prompt":"go","attachments":[files[0].id]})
                ),
                call("read_state", &json!({"taskId":task})),
                call(
                    "steer_crewmate",
                    &json!({"taskId":task,"text":"now the other file"})
                ),
                call("read_state", &json!({"taskId":task})),
                call("steer_crewmate", &json!({"taskId":task,"text":"and go on"})),
            ]),
            immediate_turn(),
            immediate_turn()
        ]),
    ));
    let (assistant, crew) = fixture.start().await;
    let lines = fixture
        .wait_for_crew_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("and go on"))
        })
        .await;
    let holding = |content: &str| {
        prompt_parts(&lines)
            .iter()
            .filter(|parts| parts.iter().any(|part| part["text"] == content))
            .map(|parts| parts[0]["text"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(holding("first").len(), 1);
    let second = holding("second");
    assert_eq!(second.len(), 1);
    assert!(second[0].contains("now the other file"), "{second:?}");
    let assistant_lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "read_state").len() == 2)
        .await;
    let sent = mcp_results(&assistant_lines, "read_state")
        .iter()
        .map(|line| line["result"]["structuredContent"]["sentAttachments"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        sent,
        [json!([files[0].id]), json!([files[0].id, files[1].id])]
    );
    fixture.stop(assistant, crew).await;
}

fn create(title: &str, attachments: &Value, save_as: &str) -> Value {
    let mut step = call(
        "create_task",
        &json!({"title":title,"brief":"b","attachments":attachments}),
    );
    step["saveAs"] = json!(save_as);
    step
}

fn spawn(task: &str, prompt: &str) -> Value {
    call("spawn_crewmate", &json!({"taskId":task,"prompt":prompt}))
}

fn steer(task: &str, text: &str) -> Value {
    call("steer_crewmate", &json!({"taskId":task,"text":text}))
}

async fn files_with(
    fixture: &Fixture,
    words: &[&'static str],
    contents: &[&str],
) -> Vec<Vec<String>> {
    let awaited = words.to_vec();
    let lines = fixture
        .wait_for_crew_log(move |lines| {
            let prompts = received_prompts(lines);
            awaited
                .iter()
                .all(|words| prompts.iter().any(|prompt| prompt.contains(words)))
        })
        .await;
    let prompts = prompt_parts(&lines);
    words
        .iter()
        .map(|words| {
            let prompt = prompts
                .iter()
                .find(|parts| {
                    parts[0]["text"]
                        .as_str()
                        .is_some_and(|text| text.contains(words))
                })
                .expect("prompt");
            contents
                .iter()
                .filter(|content| prompt.iter().any(|part| part["text"] == **content))
                .map(|content| (*content).to_owned())
                .collect()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_chosen_for_one_task_never_reach_another() {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    fixture.replace_crew_script(&base_script(
        "crew-session-{unique}",
        &json!([immediate_turn(), immediate_turn()]),
    ));
    let files = post(
        &fixture,
        vec![("a.txt", b"alpha".to_vec()), ("b.txt", b"beta".to_vec())],
    )
    .await;
    let (one, two) = ("{{one.task.id}}", "{{two.task.id}}");
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            turn(&[
                create("One", &json!([files[0].id]), "one"),
                create("Two", &json!([files[1].id]), "two"),
                spawn(one, "start the first"),
                spawn(two, "start the second"),
                steer(one, "more for the first"),
                steer(two, "more for the second"),
            ]),
            immediate_turn(),
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
    ));
    let (assistant, crew) = fixture.start().await;
    let got = files_with(
        &fixture,
        &[
            "start the first",
            "start the second",
            "more for the first",
            "more for the second",
        ],
        &["alpha", "beta"],
    )
    .await;
    assert_eq!(got, [vec!["alpha"], vec!["beta"], vec![], vec![]]);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_created_with_an_empty_list_gets_no_files() {
    let fixture = Fixture::new(&json!([]), &json!([immediate_turn(), immediate_turn()])).await;
    post(&fixture, vec![("a.txt", b"alpha".to_vec())]).await;
    let task = "{{created.task.id}}";
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            turn(&[
                create("Build it", &json!([]), "created"),
                spawn(task, "start without"),
                steer(task, "go on without"),
            ]),
            immediate_turn(),
            immediate_turn()
        ]),
    ));
    let (assistant, crew) = fixture.start().await;
    let got = files_with(&fixture, &["start without", "go on without"], &["alpha"]).await;
    assert_eq!(got, [Vec::<String>::new(), vec![]]);
    let task = &fixture.tasks()[0];
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .task_attachments(task.id)
            .expect("files")
            .is_empty()
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_left_out_at_the_start_comes_with_a_steer_in_a_later_message() {
    let fixture = Fixture::new(&json!([]), &json!([immediate_turn(), immediate_turn()])).await;
    let writer = fixture.store.writer();
    let files = post(
        &fixture,
        vec![("a.txt", b"alpha".to_vec()), ("b.txt", b"beta".to_vec())],
    )
    .await;
    let first = fixture.assistant_messages().remove(0);
    let (task, _) = writer
        .create_task_from_message(fixture.project.id, "Build it", "b", first.id, None)
        .await
        .expect("task");
    fixture.post_user("go on").await;
    let task = task.id.to_string();
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            turn(&[call(
                "spawn_crewmate",
                &json!({"taskId":task,"prompt":"start with one","attachments":[files[0].id]})
            )]),
            turn(&[steer(&task, "now the rest")]),
            immediate_turn(),
            immediate_turn()
        ]),
    ));
    let (assistant, crew) = fixture.start().await;
    let got = files_with(
        &fixture,
        &["start with one", "now the rest"],
        &["alpha", "beta"],
    )
    .await;
    assert_eq!(got, [["alpha"], ["beta"]]);
    fixture.stop(assistant, crew).await;
}

fn steer_with(task: &str, text: &str, attachments: &Value) -> Value {
    call(
        "steer_crewmate",
        &json!({"taskId":task,"text":text,"attachments":attachments}),
    )
}

async fn older_task(fixture: &Fixture) -> TaskId {
    fixture.replace_crew_script(&base_script(
        "crew-session-{unique}",
        &json!([immediate_turn(), immediate_turn(), immediate_turn()]),
    ));
    let message = fixture.post_user("start the older job").await;
    let (task, _) = fixture
        .store
        .writer()
        .create_task_from_message(fixture.project.id, "Older", "b", message.id, None)
        .await
        .expect("task");
    task.id
}

fn script_turns(fixture: &Fixture, turns: Vec<Value>) {
    let turns = turns
        .into_iter()
        .chain(std::iter::repeat_with(immediate_turn).take(5))
        .collect::<Vec<_>>();
    fixture.replace_assistant_script(&base_script("assistant-session", &json!(turns)));
}

fn files_of(fixture: &Fixture, task: TaskId) -> Vec<Attachment> {
    fixture
        .store
        .reader()
        .expect("reader")
        .task_attachments(task)
        .expect("files")
}

async fn a_file_for_a_new_task_stays_away_from_the_older_one(steer_first: bool) {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    let older = older_task(&fixture).await;
    let files = post(&fixture, vec![("a.txt", b"alpha".to_vec())]).await;
    let old = older.to_string();
    let mut steps = vec![
        create("New", &json!([files[0].id]), "new"),
        steer(&old, "refused hurry"),
    ];
    if steer_first {
        steps.reverse();
    }
    steps.push(spawn("{{new.task.id}}", "start the new job"));
    steps.push(steer_with(&old, "please hurry", &json!([])));
    script_turns(
        &fixture,
        vec![turn(&[spawn(&old, "start the older job")]), turn(&steps)],
    );
    let (assistant, crew) = fixture.start().await;
    let got = files_with(
        &fixture,
        &["start the older job", "start the new job", "please hurry"],
        &["alpha"],
    )
    .await;
    assert_eq!(got, [vec![], vec!["alpha"], vec![]]);
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "steer_crewmate").len() == 2)
        .await;
    let refused = refusal(&mcp_results(&lines, "steer_crewmate")[0]);
    assert!(
        refused.contains("\"a.txt\"") && refused.contains(&files[0].id.to_string()),
        "{refused}"
    );
    let crew_lines = fixture.wait_for_crew_log(|_| true).await;
    assert!(
        received_prompts(&crew_lines)
            .iter()
            .all(|prompt| !prompt.contains("refused hurry"))
    );
    assert!(files_of(&fixture, older).is_empty());
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_given_to_a_new_task_never_reaches_an_older_one_steered_after_it() {
    a_file_for_a_new_task_stays_away_from_the_older_one(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_meant_for_a_new_task_never_reaches_an_older_one_steered_before_it() {
    a_file_for_a_new_task_stays_away_from_the_older_one(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_task_gets_only_the_files_of_the_message_that_were_chosen() {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    let older = older_task(&fixture).await;
    let files = post(
        &fixture,
        vec![
            ("a.txt", b"alpha".to_vec()),
            ("b.txt", vec![b'b'; 1_500]),
            ("shot.png", PICTURE.to_vec()),
        ],
    )
    .await;
    let old = older.to_string();
    let read = call("read_state", &json!({"taskId":old}));
    script_turns(
        &fixture,
        vec![
            immediate_turn(),
            turn(&[
                spawn(&old, "refused start"),
                read,
                call(
                    "spawn_crewmate",
                    &json!({"taskId":old,"prompt":"start with one","attachments":[files[0].id]}),
                ),
                steer(&old, "refused steer"),
                steer_with(&old, "go on without", &json!([])),
            ]),
        ],
    );
    let (assistant, crew) = fixture.start().await;
    let got = files_with(
        &fixture,
        &["start with one", "go on without"],
        &["alpha", &"b".repeat(1_500)],
    )
    .await;
    assert_eq!(got, [vec!["alpha"], vec![]]);
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "steer_crewmate").len() == 2)
        .await;
    let ids = files
        .iter()
        .map(|file| file.id.to_string())
        .collect::<Vec<_>>();
    let start = refusal(&mcp_results(&lines, "spawn_crewmate")[0]);
    for (id, words) in ids.iter().zip([
        "\"a.txt\" (text file, 5 B)",
        "\"b.txt\" (text file, 2 KB)",
        "\"shot.png\" (picture, 67 B)",
    ]) {
        assert!(
            start
                .lines()
                .any(|line| line.contains(words) && line.contains(id)),
            "{start}"
        );
    }
    let state = &mcp_results(&lines, "read_state")[0]["result"]["structuredContent"];
    assert_eq!(state["sessions"], json!([]));
    assert_eq!(state["attachments"], json!([]));
    let steered = refusal(&mcp_results(&lines, "steer_crewmate")[0]);
    assert!(!steered.contains(&ids[0]), "{steered}");
    assert!(
        steered.contains(&ids[1]) && steered.contains(&ids[2]),
        "{steered}"
    );
    let crew_lines = fixture.wait_for_crew_log(|_| true).await;
    assert!(
        received_prompts(&crew_lines)
            .iter()
            .all(|prompt| !prompt.contains("refused"))
    );
    assert_eq!(files_of(&fixture, older), files[..1]);
    let prompts = received_prompts(&lines);
    assert!(!prompts[0].contains(&ids[0]), "{}", prompts[0]);
    assert!(prompts[1].contains(&ids[0]), "{}", prompts[1]);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_from_another_project_is_sent_only_by_its_id() {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    let older = older_task(&fixture).await;
    let writer = fixture.store.writer();
    let other = writer
        .create_project(
            "other",
            fixture
                .dir
                .path()
                .join("other")
                .to_string_lossy()
                .into_owned(),
        )
        .await
        .expect("project");
    let message = writer
        .post_user_message_with_files(
            other.id,
            "look at this".to_owned(),
            vec![AttachmentFile {
                name: "a.txt".to_owned(),
                content: b"alpha".to_vec(),
            }],
        )
        .await
        .expect("post");
    let InboxMessageBody::UserMessage { attachments, .. } = message.body else {
        panic!("not a user message")
    };
    let id = attachments[0].id;
    let old = older.to_string();
    script_turns(
        &fixture,
        vec![
            turn(&[spawn(&old, "start the older job")]),
            turn(&[
                steer(&old, "refused steer"),
                steer_with(&old, "see the file", &json!([id])),
            ]),
        ],
    );
    let (assistant, crew) = fixture.start().await;
    let got = files_with(
        &fixture,
        &["start the older job", "see the file"],
        &["alpha"],
    )
    .await;
    assert_eq!(got, [vec![], vec!["alpha"]]);
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "steer_crewmate").len() == 2)
        .await;
    let refused = refusal(&mcp_results(&lines, "steer_crewmate")[0]);
    assert!(refused.contains(&id.to_string()), "{refused}");
    let crew_lines = fixture.wait_for_crew_log(|_| true).await;
    assert!(
        received_prompts(&crew_lines)
            .iter()
            .all(|prompt| !prompt.contains("refused steer"))
    );
    fixture.stop(assistant, crew).await;
}

async fn full_task(fixture: &Fixture) -> (TaskId, Vec<Attachment>, Attachment) {
    let writer = fixture.store.writer();
    let mut large = PICTURE.to_vec();
    large.resize(MESSAGE_MAX_BYTES / 4, 0);
    let mut files = Vec::new();
    for _ in 0..TASK_MAX_BYTES / MESSAGE_MAX_BYTES {
        files.extend(post(fixture, vec![("shot.png", large.clone()); 4]).await);
    }
    let mut extra = post(fixture, vec![("extra.txt", b"x".to_vec())]).await;
    let messages = fixture.assistant_messages();
    let (task, _) = writer
        .create_task_from_message(
            fixture.project.id,
            "Build it",
            "b",
            messages[0].id,
            Some(files.iter().map(|file| file.id).collect()),
        )
        .await
        .expect("task");
    for message in messages {
        writer
            .acknowledge_inbox_message(message.id)
            .await
            .expect("acknowledge");
    }
    (task.id, files, extra.remove(0))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crewmate_is_not_started_with_more_files_than_a_task_can_keep() {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    let (task, files, extra) = full_task(&fixture).await;
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([turn(&[call(
            "spawn_crewmate",
            &json!({"taskId":task,"prompt":"go","attachments":[extra.id]})
        )])]),
    ));
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("start it").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "spawn_crewmate").is_empty())
        .await;
    let refused = refusal(&mcp_results(&lines, "spawn_crewmate")[0]);
    assert!(
        refused.contains("nothing was sent or changed")
            && refused.contains("at most 50.0 MB for one task"),
        "{refused}"
    );
    assert_eq!(files_of(&fixture, task), files);
    assert!(fixture.sessions(task).is_empty());
    assert!(!fixture.dir.path().join("worktrees").exists());
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_with_more_files_than_a_task_can_keep_is_refused() {
    let fixture = Fixture::new(&json!([]), &json!([immediate_turn(), immediate_turn()])).await;
    let (task, files, extra) = full_task(&fixture).await;
    let id = task.to_string();
    script_turns(
        &fixture,
        vec![turn(&[
            call(
                "spawn_crewmate",
                &json!({"taskId":id,"prompt":"start the job","attachments":[]}),
            ),
            steer_with(&id, "refused steer", &json!([extra.id])),
            steer_with(&id, "go on without", &json!([])),
        ])],
    );
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("start it").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "steer_crewmate").len() == 2)
        .await;
    let refused = refusal(&mcp_results(&lines, "steer_crewmate")[0]);
    assert!(
        refused.contains("nothing was sent or changed")
            && refused.contains("at most 50.0 MB for one task"),
        "{refused}"
    );
    assert_eq!(files_of(&fixture, task), files);
    let crew_lines = fixture
        .wait_for_crew_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("go on without"))
        })
        .await;
    assert!(
        received_prompts(&crew_lines)
            .iter()
            .all(|prompt| !prompt.contains("refused steer"))
    );
    fixture.stop(assistant, crew).await;
}

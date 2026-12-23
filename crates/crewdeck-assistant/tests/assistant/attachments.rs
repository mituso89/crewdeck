use crewdeck_store::AttachmentFile;
use crewdeck_types::{Attachment, InboxMessageBody};
use serde_json::{Value, json};

use crate::support::{Fixture, base_script, immediate_turn, mcp_results, received_prompts};

const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\n\x00\xffpixels";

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
    assert_eq!(crewmate[4]["data"], "iVBORw0KGgoA/3BpeGVscw==");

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

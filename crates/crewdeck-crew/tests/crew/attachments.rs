use crewdeck_crew::{Error, SpawnRequest};
use crewdeck_store::{AttachmentFile, MessageContent};
use crewdeck_types::{AgentKind, Attachment, AttachmentId, InboxMessageBody, SessionState};
use serde_json::{Value, json};

use crate::support::{
    Fixture, PICTURE, base_script, immediate_turn, next_event, spawn_and_wait, wait_for_death,
    wait_for_turn,
};

const NOTES: &str = "first line\r\n<script>alert(1)</script>\n# Attachments\n";

fn script(turns: &Value, image: bool) -> Value {
    let mut script = base_script(turns);
    script["initialize"]["image"] = json!(image);
    script
}

async fn fixture(image: bool) -> Fixture {
    let turns = json!([immediate_turn(), immediate_turn()]);
    let fixture = Fixture::new(&turns).await;
    fixture.rewrite_script(&script(&turns, image));
    fixture
}

async fn post(fixture: &Fixture, picture: bool) -> Vec<Attachment> {
    let mut files = vec![AttachmentFile {
        name: "notes.md".to_owned(),
        content: NOTES.as_bytes().to_vec(),
    }];
    if picture {
        files.push(AttachmentFile {
            name: "shot.png".to_owned(),
            content: PICTURE.to_vec(),
        });
    }
    let message = fixture
        .store
        .writer()
        .post_user_message_with_files(fixture.task.project_id, "look".to_owned(), files)
        .await
        .expect("post");
    let InboxMessageBody::UserMessage { attachments, .. } = message.body else {
        panic!("not a user message")
    };
    attachments
}

fn ids(attachments: &[Attachment]) -> Vec<AttachmentId> {
    attachments.iter().map(|attachment| attachment.id).collect()
}

fn request(fixture: &Fixture, attachments: &[Attachment]) -> SpawnRequest {
    SpawnRequest {
        attachments: ids(attachments),
        ..fixture.spawn_request("fix it")
    }
}

fn prompts(lines: &[Value]) -> Vec<Vec<Value>> {
    lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/prompt")
        .filter_map(|line| line["message"]["params"]["prompt"].as_array().cloned())
        .collect()
}

fn assert_whole(prompt: &[Value]) {
    let text = prompt[0]["text"].as_str().expect("text");
    assert!(text.contains("\"notes.md\" (text file,"), "{text}");
    assert!(text.contains("\"shot.png\" (picture,"), "{text}");
    assert_eq!(prompt[2]["text"], NOTES);
    assert_eq!(
        prompt[4],
        json!({"type":"image","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGP4DwABAQEAsTj2FAAAAABJRU5ErkJggg==","mimeType":"image/png"})
    );
    assert_eq!(prompt.len(), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crewmate_gets_the_text_and_the_picture_byte_for_byte() {
    let fixture = fixture(true).await;
    let files = post(&fixture, true).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(request(&fixture, &files))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    let sent = prompts(&fixture.log_lines());
    assert_eq!(sent.len(), 1);
    assert_whole(&sent[0]);
    let reader = fixture.store.reader().expect("reader");
    assert_eq!(
        reader
            .task_attachments(fixture.task.id)
            .expect("task files"),
        files
    );
    assert_eq!(
        reader.picture_support(AgentKind::Devin).expect("support"),
        Some(true)
    );
    drop(reader);
    let status = std::process::Command::new("git")
        .current_dir(
            fixture
                .dir
                .path()
                .join("worktrees")
                .join(fixture.task.id.to_string()),
        )
        .args(["status", "--porcelain", "--ignored"])
        .output()
        .expect("git status");
    assert_eq!(String::from_utf8_lossy(&status.stdout), "");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_brings_its_files_along() {
    let fixture = fixture(true).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "first").await;
    let files = post(&fixture, true).await;
    supervisor
        .steer(
            session.id,
            MessageContent {
                text: "see this".to_owned(),
                attachments: ids(&files),
            },
        )
        .await
        .expect("steer");
    wait_for_turn(&mut events, session.id).await;
    let sent = prompts(&fixture.log_lines());
    assert_whole(&sent[1]);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picture_the_agent_cannot_take_is_said_and_never_left_out() {
    let fixture = fixture(false).await;
    let files = post(&fixture, true).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let first = supervisor.spawn(request(&fixture, &files)).await;
    if let Ok(session) = &first {
        let reason = wait_for_death(&mut events, session.id).await;
        assert!(reason.contains("does not accept pictures"), "{reason}");
        assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    }
    assert!(prompts(&fixture.log_lines()).is_empty());
    let second = supervisor.spawn(request(&fixture, &files)).await;
    assert!(
        matches!(second, Err(Error::PicturesRefused(_))),
        "{second:?}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_file_reaches_an_agent_without_picture_support() {
    let fixture = fixture(false).await;
    let files = post(&fixture, false).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(request(&fixture, &files))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    let sent = prompts(&fixture.log_lines());
    assert_eq!(sent[0][2]["text"], NOTES);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_with_files_survives_a_crash_and_arrives_once() {
    let turns = json!([
        {"steps":[{"type":"waitForCancel"}],"response":{"stopReason":"cancelled","usage":null}}
    ]);
    let fixture = Fixture::with_steer(&turns, crewdeck_acp::SteerMode::Queue).await;
    fixture.rewrite_script(&script(&turns, true));
    let files = post(&fixture, true).await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("first"))
        .await
        .expect("spawn");
    fixture
        .wait_for_log(|lines| prompts(lines).len() == 1)
        .await;
    supervisor
        .steer(
            session.id,
            MessageContent {
                text: "see this".to_owned(),
                attachments: ids(&files),
            },
        )
        .await
        .expect("steer");
    let (fixture, supervisor) = fixture.crash(supervisor).await;
    fixture.rewrite_script(&script(&json!([immediate_turn(), immediate_turn()]), true));
    let mut events = supervisor.subscribe();
    let outcomes = supervisor.resume_all().await.expect("resume");
    assert_eq!(outcomes.len(), 1);
    fixture.wait_for_crew_empty(session.id).await;
    let _ = next_event(&mut events).await;
    let with_picture = prompts(&fixture.log_lines())
        .into_iter()
        .filter(|prompt| prompt.iter().any(|part| part["type"] == "image"))
        .collect::<Vec<_>>();
    assert_eq!(with_picture.len(), 1);
    assert_whole(&with_picture[0]);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quit_sends_a_cut_off_message_again_with_its_files_and_a_finished_one_not() {
    let waiting = json!({
        "steps":[{
            "type":"permission",
            "toolCall":{"toolCallId":"call-1","title":"touch gate.txt","kind":"execute"},
            "options":[
                {"optionId":"allow_once","name":"allow_once","kind":"allow_once"},
                {"optionId":"reject_once","name":"reject_once","kind":"reject_once"}
            ]
        }],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(&json!([])).await;
    fixture.rewrite_script(&script(&json!([immediate_turn(), waiting]), true));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let finished = post(&fixture, true).await;
    let session = supervisor
        .spawn(request(&fixture, &finished))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    let cut_off = post(&fixture, true).await;
    supervisor
        .steer(
            session.id,
            MessageContent {
                text: "see this".to_owned(),
                attachments: ids(&cut_off),
            },
        )
        .await
        .expect("steer");
    fixture
        .wait_for_assistant(|message| {
            matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        })
        .await;

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let waiting = fixture.crew_messages(session.id);
    assert_eq!(waiting.len(), 1);
    let InboxMessageBody::UserText { attachments, .. } = &waiting[0].body else {
        panic!("not a crew message")
    };
    assert_eq!(*attachments, cut_off);
    fixture.rewrite_script(&script(&json!([immediate_turn(), immediate_turn()]), true));
    let mut events = supervisor.subscribe();
    let outcomes = supervisor.resume_all().await.expect("resume");
    assert_eq!(outcomes.len(), 1);
    wait_for_turn(&mut events, session.id).await;
    fixture.wait_for_crew_empty(session.id).await;

    let sent = prompts(&fixture.log_lines());
    assert_eq!(sent.len(), 3);
    for prompt in &sent {
        assert_whole(prompt);
    }
    let texts = sent
        .iter()
        .map(|prompt| prompt[0]["text"].as_str().expect("text"))
        .collect::<Vec<_>>();
    assert!(texts[0].contains("fix it"), "{}", texts[0]);
    assert!(texts[1].starts_with("see this"), "{}", texts[1]);
    assert!(
        texts[2].starts_with("An earlier attempt to deliver this message did not finish.")
            && texts[2].ends_with(texts[1]),
        "{}",
        texts[2]
    );
    fixture.stop(supervisor).await;
}

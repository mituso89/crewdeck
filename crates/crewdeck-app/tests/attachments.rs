#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};

use crewdeck_acp::{AgentProfile, Launch};
use crewdeck_app::{AppState, checked_picture, read_dropped};
use crewdeck_core::MemorySecretStore;
use crewdeck_types::{
    AgentKind, AttachmentContent, AttachmentId, Conversation, CoreCommand, InboxMessage,
    NewAttachment, PictureSupport, ProjectId, SubmitText, WorkerLocation,
};
use serde_json::json;
use tempfile::TempDir;

#[path = "support/core_calls.rs"]
mod core_calls;

use core_calls::core_calls;

core_calls! {
    attachment_content(attachment_id: AttachmentId) -> AttachmentContent(AttachmentContent) = CoreCommand::AttachmentContent { attachment_id };
    conversation() -> Conversation(Conversation) = CoreCommand::Conversation;
    picture_support(project_id: ProjectId) -> PictureSupport(PictureSupport) = CoreCommand::PictureSupport { project_id };
    submit_text(input: SubmitText) -> Message(InboxMessage) = CoreCommand::SubmitText(input);
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0:~\x9bU\0\0\0\nIDATx\x9cc\xf8\x0f\0\x01\x01\x01\0\xb18\xf6\x14\0\0\0\0IEND\xaeB`\x82";
const PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGP4DwABAQEAsTj2FAAAAABJRU5ErkJggg==";

struct Fixture {
    dir: TempDir,
    state: AppState,
    project: ProjectId,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(MemorySecretStore::default()),
        HashMap::new(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    let project = state
        .core
        .store
        .writer()
        .create_project("demo", dir.path().to_string_lossy().into_owned())
        .await
        .unwrap()
        .id;
    Fixture {
        dir,
        state,
        project,
    }
}

impl Fixture {
    async fn submit(&self, text: &str, base64: &str) -> Result<(), String> {
        submit_text(
            &self.state,
            SubmitText {
                project_id: self.project,
                text: text.to_owned(),
                attachments: vec![NewAttachment {
                    name: "shot.png".to_owned(),
                    base64: base64.to_owned(),
                }],
            },
        )
        .await
        .map(drop)
        .map_err(|error| error.message)
    }

    async fn support(&mut self, crew: Vec<AgentProfile>) -> PictureSupport {
        Arc::get_mut(&mut self.state.core).unwrap().profiles.crew = crew;
        picture_support(&self.state, self.project).await.unwrap()
    }

    fn crew(&self, image: bool) -> Vec<AgentProfile> {
        let script = self.dir.path().join(format!("script-{image}.json"));
        let value = json!({
            "initialize": {"close": true, "image": image},
            "sessionNew": {"sessionId": "fake-session"},
            "turns": []
        });
        std::fs::write(&script, value.to_string()).unwrap();
        let mut profile = AgentProfile::for_agent(AgentKind::Devin);
        profile.launch = Launch::new(fake_agent());
        profile.launch.args = vec![
            "--script".to_owned(),
            script.to_string_lossy().into_owned(),
            "--log".to_owned(),
            self.dir
                .path()
                .join("log.jsonl")
                .to_string_lossy()
                .into_owned(),
        ];
        vec![profile]
    }
}

fn fake_agent() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let target = Path::new(env!("CARGO_BIN_EXE_crewdeck")).parent().unwrap();
            let program = target.join(format!(
                "crewdeck-fake-acp-agent{}",
                std::env::consts::EXE_SUFFIX
            ));
            if !program.exists() {
                let built = Command::new(env!("CARGO"))
                    .args(["build", "-p", "crewdeck-acp", "--bins"])
                    .status()
                    .unwrap();
                assert!(built.success());
            }
            program
        })
        .clone()
}

#[tokio::test]
async fn a_message_of_only_a_picture_is_sent_and_opens_again() {
    let fixture = fixture().await;
    fixture.submit("  ", PNG_BASE64).await.unwrap();
    let conversation = conversation(&fixture.state).await.unwrap();
    let message = &conversation.messages[0];
    assert_eq!(message.text, "");
    let content = attachment_content(&fixture.state, message.attachments[0].id)
        .await
        .unwrap();
    assert_eq!(content.base64.as_deref(), Some(PNG_BASE64));
    assert_eq!(content.attachment, message.attachments[0]);
}

#[tokio::test]
async fn content_that_did_not_arrive_whole_refuses_the_message() {
    let fixture = fixture().await;
    let refusal = fixture.submit("look", "not base64!").await.unwrap_err();
    assert!(refusal.contains("shot.png"), "{refusal}");
    assert!(
        conversation(&fixture.state)
            .await
            .unwrap()
            .messages
            .is_empty()
    );
}

#[tokio::test]
async fn picture_support_asks_the_agent_and_remembers_the_answer() {
    let mut fixture = fixture().await;
    let refused = fixture.support(fixture.crew(false)).await;
    assert!(
        matches!(&refused, PictureSupport::Refused { reason } if reason.contains("Devin")),
        "{refused:?}"
    );
    assert!(fixture.submit("look", PNG_BASE64).await.is_err());
    assert_eq!(
        fixture.support(fixture.crew(true)).await,
        PictureSupport::Accepted
    );
    assert_eq!(fixture.support(Vec::new()).await, PictureSupport::Accepted);
    fixture.submit("look", PNG_BASE64).await.unwrap();
}

#[tokio::test]
async fn picture_support_is_unknown_when_the_agent_cannot_be_asked() {
    let mut fixture = fixture().await;
    let unknown = fixture.support(Vec::new()).await;
    assert!(
        matches!(unknown, PictureSupport::Unknown { .. }),
        "{unknown:?}"
    );
}

#[tokio::test]
async fn a_cloud_project_refuses_pictures_without_starting_an_agent() {
    let mut fixture = fixture().await;
    fixture
        .state
        .core
        .store
        .writer()
        .set_project_worker_location(fixture.project, WorkerLocation::Cloud)
        .await
        .unwrap();
    let refused = fixture.support(fixture.crew(true)).await;
    assert!(
        matches!(&refused, PictureSupport::Refused { reason } if reason.contains("cloud")),
        "{refused:?}"
    );
    assert!(!fixture.dir.path().join("log.jsonl").exists());
}

#[test]
fn the_clipboard_command_hands_out_pictures_only() {
    let picture = checked_picture(PNG).unwrap();
    assert_eq!(picture.base64.as_deref(), Some(PNG_BASE64));
    assert_eq!(checked_picture(b"a password").unwrap().base64, None);
    assert!(checked_picture(b"\x00\x01\x02").is_err());
    let cut = checked_picture(&PNG[..PNG.len() / 2])
        .err()
        .unwrap()
        .message;
    assert!(
        cut.contains("damaged picture") && cut.ends_with("cannot attach it."),
        "{cut}"
    );
    let mut large = PNG.to_vec();
    large.resize(3_500_001, 0);
    assert!(checked_picture(&large).is_err());
}

#[tokio::test]
async fn dropped_files_are_read_whole_and_refused_one_by_one() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, content: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, content).unwrap();
        path
    };
    let large = std::fs::File::create(dir.path().join("large.png")).unwrap();
    large.set_len(5_000_000).unwrap();
    let dropped = read_dropped(vec![
        write("shot.txt", PNG),
        write("tool.png", b"\x7fELF\x00\x01"),
        dir.path().to_path_buf(),
        dir.path().join("large.png"),
        dir.path().join("gone.txt"),
        write("notes.md", b"notes"),
    ])
    .await;
    let read = dropped
        .files
        .iter()
        .map(|file| (file.name.as_str(), file.base64.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(read, [("shot.txt", PNG_BASE64), ("notes.md", "bm90ZXM=")]);
    let words = [
        "\"tool.png\" is not a PNG",
        "Folders cannot be attached",
        "\"large.png\" is 5.0 MB",
        "\"gone.txt\" could not be read",
    ];
    assert_eq!(dropped.problems.len(), words.len());
    for (problem, words) in dropped.problems.iter().zip(words) {
        assert!(problem.contains(words), "{problem}");
        assert!(
            !problem.contains(dir.path().to_string_lossy().as_ref()),
            "{problem}"
        );
    }
}

#[tokio::test]
async fn only_as_many_dropped_files_as_a_message_can_have_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let paths = (0..11)
        .map(|index| {
            let path = dir.path().join(format!("{index}.txt"));
            std::fs::write(&path, "x").unwrap();
            path
        })
        .collect();
    let dropped = read_dropped(paths).await;
    assert_eq!(dropped.files.len(), 8);
    assert!(
        dropped.problems[0].contains("3 of the dropped files"),
        "{:?}",
        dropped.problems
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_dropped_link_is_refused_and_never_followed() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let private = folder.join("private.txt");
    std::fs::write(&private, "private").unwrap();
    let link = |target: &Path, name: &str| {
        let path = dir.path().join(name);
        std::os::unix::fs::symlink(target, &path).unwrap();
        path
    };
    let dropped = read_dropped(vec![
        link(&private, "notes.txt"),
        link(&folder, "linked-folder"),
        link(&dir.path().join("gone"), "broken.txt"),
        dir.path().join("linked-folder").join("private.txt"),
    ])
    .await;
    assert_eq!(dropped.files.len(), 1);
    assert_eq!(dropped.files[0].name, "private.txt");
    assert_eq!(dropped.problems.len(), 3);
    for (problem, name) in dropped
        .problems
        .iter()
        .zip(["notes.txt", "linked-folder", "broken.txt"])
    {
        assert_eq!(
            *problem,
            format!(
                "\"{name}\" is a link to another file, and crewdeck does not follow links. Drop the file itself."
            )
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_swapped_for_a_pipe_never_hangs_the_read() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    let pipe = dir.path().join("pipe");
    let spare = dir.path().join("spare");
    std::fs::write(&path, "notes").unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let stop = Arc::new(AtomicBool::new(false));
    let swapping = std::thread::spawn({
        let (path, pipe, spare) = (path.clone(), pipe.clone(), spare.clone());
        let stop = Arc::clone(&stop);
        move || {
            while !stop.load(Ordering::Relaxed) {
                for (from, to) in [
                    (&path, &spare),
                    (&pipe, &path),
                    (&path, &pipe),
                    (&spare, &path),
                ] {
                    std::fs::rename(from, to).unwrap();
                }
            }
        }
    });
    let mut read = 0;
    let mut hung = false;
    for _ in 0..2_000 {
        let reading = tokio::spawn(read_dropped(vec![path.clone()]));
        let Ok(dropped) = tokio::time::timeout(std::time::Duration::from_secs(3), reading).await
        else {
            hung = true;
            break;
        };
        read += dropped.unwrap().files.len();
    }
    stop.store(true, Ordering::Relaxed);
    swapping.join().unwrap();
    if hung {
        for stuck in [&path, &pipe, &spare] {
            let _ = std::fs::OpenOptions::new().write(true).open(stuck);
        }
    }
    assert!(!hung, "a read hung on the pipe");
    assert!(read > 0);
}

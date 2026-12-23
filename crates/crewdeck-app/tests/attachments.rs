#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};

use crewdeck_acp::{AgentProfile, Launch};
use crewdeck_app::{
    AppState, MemorySecretStore, attachment_content, checked_picture, conversation,
    picture_support, submit_text,
};
use crewdeck_types::{
    AgentKind, NewAttachment, PictureSupport, ProjectId, SubmitText, WorkerLocation,
};
use serde_json::json;
use tempfile::TempDir;

const PNG_BASE64: &str = "iVBORw0KGgoA/3BpeGVscw==";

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

    async fn support(&self, crew: &[AgentProfile]) -> PictureSupport {
        picture_support(&self.state, crew, self.project)
            .await
            .unwrap()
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
    let fixture = fixture().await;
    let refused = fixture.support(&fixture.crew(false)).await;
    assert!(
        matches!(&refused, PictureSupport::Refused { reason } if reason.contains("Devin")),
        "{refused:?}"
    );
    assert!(fixture.submit("look", PNG_BASE64).await.is_err());
    assert_eq!(
        fixture.support(&fixture.crew(true)).await,
        PictureSupport::Accepted
    );
    assert_eq!(fixture.support(&[]).await, PictureSupport::Accepted);
    fixture.submit("look", PNG_BASE64).await.unwrap();
}

#[tokio::test]
async fn picture_support_is_unknown_when_the_agent_cannot_be_asked() {
    let fixture = fixture().await;
    let unknown = fixture.support(&[]).await;
    assert!(
        matches!(unknown, PictureSupport::Unknown { .. }),
        "{unknown:?}"
    );
}

#[tokio::test]
async fn a_cloud_project_refuses_pictures_without_starting_an_agent() {
    let fixture = fixture().await;
    fixture
        .state
        .store
        .writer()
        .set_project_worker_location(fixture.project, WorkerLocation::Cloud)
        .await
        .unwrap();
    let refused = fixture.support(&fixture.crew(true)).await;
    assert!(
        matches!(&refused, PictureSupport::Refused { reason } if reason.contains("cloud")),
        "{refused:?}"
    );
    assert!(!fixture.dir.path().join("log.jsonl").exists());
}

#[test]
fn the_clipboard_command_hands_out_pictures_only() {
    let picture = checked_picture(b"\x89PNG\r\n\x1a\n\x00\xffpixels").unwrap();
    assert_eq!(picture.base64.as_deref(), Some(PNG_BASE64));
    assert_eq!(checked_picture(b"a password").unwrap().base64, None);
    assert!(checked_picture(b"\x00\x01\x02").is_err());
    let mut large = b"\x89PNG\r\n\x1a\n".to_vec();
    large.resize(crewdeck_types::PICTURE_MAX_BYTES + 1, 0);
    assert!(checked_picture(&large).is_err());
}

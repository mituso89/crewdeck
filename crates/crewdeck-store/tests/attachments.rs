#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use crewdeck_store::{
    AttachmentError, AttachmentFile, CONTENT_KEPT_MS, Error, MessageContent, SCHEMA_VERSION, Store,
    check_attachment,
};
use crewdeck_types::{
    AgentKind, Attachment, AttachmentId, AttachmentType, InboxMessage, InboxMessageBody,
    InboxRecipient, ManualClock, ProjectId, TASK_MAX_BYTES, TaskState, WorkerLocation,
};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use tempfile::TempDir;

const START_MS: i64 = 1_000;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0:~\x9bU\0\0\0\nIDATx\x9cc\xf8\x0f\0\x01\x01\x01\0\xb18\xf6\x14\0\0\0\0IEND\xaeB`\x82";

fn picture(size: usize) -> Vec<u8> {
    let mut content = PNG.to_vec();
    content.resize(size, 7);
    content
}

fn file(name: &str, content: impl Into<Vec<u8>>) -> AttachmentFile {
    AttachmentFile {
        name: name.to_owned(),
        content: content.into(),
    }
}

fn open(dir: &Path, clock: &ManualClock) -> Store {
    Store::open_with_clock(dir.join("crewdeck.db"), Arc::new(clock.clone())).unwrap()
}

struct Fixture {
    dir: TempDir,
    clock: ManualClock,
    store: Store,
    project: ProjectId,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START_MS);
        let store = open(dir.path(), &clock);
        let project = store
            .writer()
            .create_project("demo", "/repos/demo")
            .await
            .unwrap()
            .id;
        Self {
            dir,
            clock,
            store,
            project,
        }
    }

    async fn post(&self, text: &str, files: Vec<AttachmentFile>) -> Result<InboxMessage, Error> {
        self.store
            .writer()
            .post_user_message_with_files(self.project, text.to_owned(), files)
            .await
    }

    async fn refusal(&self, files: Vec<AttachmentFile>) -> String {
        let error = self.post("look", files).await.unwrap_err();
        assert!(matches!(error, Error::Attachment(_)), "{error:?}");
        error.to_string()
    }

    fn inbox(&self) -> Vec<InboxMessage> {
        self.store
            .reader()
            .unwrap()
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .unwrap()
    }

    fn content(&self, attachment: &Attachment) -> Option<Vec<u8>> {
        self.store
            .reader()
            .unwrap()
            .attachment_content(attachment.id)
            .unwrap()
    }
}

fn attached(message: &InboxMessage) -> Vec<Attachment> {
    match &message.body {
        InboxMessageBody::UserMessage { attachments, .. }
        | InboxMessageBody::UserText { attachments, .. } => attachments.clone(),
        _ => Vec::new(),
    }
}

#[tokio::test]
async fn a_message_keeps_its_files_byte_for_byte_over_a_restart() {
    let fixture = Fixture::new().await;
    let shot = picture(5_000);
    let notes = "line one\r\nligne deux \u{e9}\n".as_bytes().to_vec();
    fixture
        .post(
            "",
            vec![
                file("shot.txt", shot.clone()),
                file("../../notes.md", notes.clone()),
            ],
        )
        .await
        .unwrap();
    let Fixture {
        dir,
        clock,
        store,
        project,
    } = fixture;
    store.close().await;
    drop(store);
    let store = open(dir.path(), &clock);
    let fixture = Fixture {
        dir,
        clock,
        store,
        project,
    };
    let attachments = attached(&fixture.inbox()[0]);
    assert_eq!(attachments[0].media_type, AttachmentType::Png);
    assert_eq!(attachments[1].media_type, AttachmentType::Text);
    assert!(
        !attachments[1].name.contains('/'),
        "{}",
        attachments[1].name
    );
    assert_eq!(fixture.content(&attachments[0]), Some(shot));
    assert_eq!(fixture.content(&attachments[1]), Some(notes));
}

#[tokio::test]
async fn a_refused_file_refuses_the_whole_message_and_says_why() {
    let fixture = Fixture::new().await;
    let good = || file("good.txt", "fine");
    let svg_like = file("page.png", b"\x00\x01\x02binary".to_vec());
    for (files, words) in [
        (
            vec![good(), svg_like],
            "\"page.png\" is not a PNG, JPEG, GIF or WebP picture",
        ),
        (vec![good(), file("none.txt", "")], "\"none.txt\" is empty"),
        (
            vec![file("big.png", picture(3_500_001))],
            "a picture can be at most 3.5 MB",
        ),
        (
            vec![file("big.log", "a".repeat(200_001))],
            "a text file can be at most 200 KB",
        ),
        (
            (0..9).map(|_| good()).collect(),
            "at most 8 attachments; this one has 9",
        ),
        (
            [200_000, 200_000, 1]
                .map(|size| file("log", "a".repeat(size)))
                .into(),
            "at most 400 KB of text files",
        ),
        (
            [3_500_000, 3_500_000, 3_000_001]
                .map(|size| file("shot", picture(size)))
                .into(),
            "a message can have at most 10.0 MB",
        ),
    ] {
        let refusal = fixture.refusal(files).await;
        assert!(refusal.contains(words), "{refusal}");
    }
    assert!(fixture.inbox().is_empty());
    assert!(fixture.post("  ", Vec::new()).await.is_err());
}

#[tokio::test]
async fn a_message_at_every_limit_is_accepted() {
    let fixture = Fixture::new().await;
    let files = vec![
        file("1", picture(3_500_000)),
        file("2", picture(3_500_000)),
        file("3", picture(2_600_000)),
        file("4", "a".repeat(200_000)),
        file("5", "b".repeat(199_997)),
        file("6", "c"),
        file("7", "d"),
        file("8", "e"),
    ];
    let message = fixture.post("limits", files).await.unwrap();
    assert_eq!(attached(&message).len(), 8);
}

#[tokio::test]
async fn a_picture_is_refused_when_the_agent_or_the_cloud_cannot_take_it() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let shot = || vec![file("shot.png", picture(100))];
    fixture.post("unknown is allowed", shot()).await.unwrap();
    writer
        .record_picture_support(AgentKind::Devin, false)
        .await
        .unwrap();
    let refusal = fixture.refusal(shot()).await;
    assert!(refusal.contains("Devin"), "{refusal}");
    fixture
        .post("text still goes", vec![file("a.txt", "a")])
        .await
        .unwrap();
    writer
        .record_picture_support(AgentKind::Devin, true)
        .await
        .unwrap();
    fixture.post("allowed again", shot()).await.unwrap();
    writer
        .set_project_worker_location(fixture.project, WorkerLocation::Cloud)
        .await
        .unwrap();
    let refusal = fixture.refusal(shot()).await;
    assert!(refusal.contains("cloud"), "{refusal}");
    assert_eq!(fixture.inbox().len(), 3);
}

#[tokio::test]
async fn a_task_gets_all_files_or_exactly_the_chosen_ones() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let message = fixture
        .post("two jobs", vec![file("a.txt", "a"), file("b.txt", "b")])
        .await
        .unwrap();
    let files = attached(&message);
    let reader = fixture.store.reader().unwrap();
    let later = fixture
        .post("later", vec![file("c.txt", "c")])
        .await
        .unwrap();
    assert!(
        reader
            .unplaced_attachments(fixture.project, message.seq)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        reader
            .unplaced_attachments(fixture.project, later.seq)
            .unwrap(),
        files
    );
    let (one, _) = writer
        .create_task_from_message(
            fixture.project,
            "one",
            "brief",
            message.id,
            Some(vec![files[1].id]),
        )
        .await
        .unwrap();
    assert_eq!(reader.task_attachments(one.id).unwrap(), [files[1].clone()]);
    assert_eq!(
        reader
            .unplaced_attachments(fixture.project, later.seq)
            .unwrap(),
        [files[0].clone()]
    );
    let (all, _) = writer
        .create_task_from_message(fixture.project, "all", "brief", message.id, None)
        .await
        .unwrap();
    let (none, _) = writer
        .create_task_from_message(
            fixture.project,
            "none",
            "brief",
            message.id,
            Some(Vec::new()),
        )
        .await
        .unwrap();
    assert_eq!(reader.task_attachments(all.id).unwrap(), files);
    assert!(reader.task_attachments(none.id).unwrap().is_empty());
    assert!(
        reader
            .unplaced_attachments(fixture.project, later.seq)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_task_is_older_than_the_messages_after_the_one_it_came_from() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let unasked = writer
        .create_task(fixture.project, "unasked", "brief")
        .await
        .unwrap();
    fixture.clock.advance_to(START_MS + 1);
    let first = fixture.post("first", Vec::new()).await.unwrap();
    let second = fixture.post("second", Vec::new()).await.unwrap();
    fixture.clock.advance_to(START_MS + 2);
    let (asked, _) = writer
        .create_task_from_message(fixture.project, "asked", "brief", first.id, None)
        .await
        .unwrap();
    let late = writer
        .create_task(fixture.project, "late", "brief")
        .await
        .unwrap();
    let reader = fixture.store.reader().unwrap();
    for (task, message, older) in [
        (&unasked, &first, true),
        (&asked, &first, false),
        (&asked, &second, true),
        (&late, &second, false),
    ] {
        assert_eq!(
            reader.task_is_older(task.id, message.id).unwrap(),
            older,
            "{} and message {}",
            task.title,
            message.seq
        );
    }
}

#[tokio::test]
async fn old_content_goes_only_when_nothing_needs_it_and_its_name_stays() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let used = fixture
        .post("used", vec![file("used.txt", "used")])
        .await
        .unwrap();
    let waiting = fixture
        .post("waiting", vec![file("waiting.txt", "w")])
        .await
        .unwrap();
    let (task, _) = writer
        .create_task_from_message(fixture.project, "job", "brief", used.id, None)
        .await
        .unwrap();
    writer.acknowledge_inbox_message(used.id).await.unwrap();
    let used = attached(&used).remove(0);
    let waiting = attached(&waiting).remove(0);

    fixture.clock.advance_to(START_MS + CONTENT_KEPT_MS);
    fixture
        .post("sweep", vec![file("new.txt", "n")])
        .await
        .unwrap();
    assert!(fixture.content(&used).is_some());

    writer
        .transition_task(task.id, TaskState::Cancelled, None)
        .await
        .unwrap();
    fixture
        .post("sweep", vec![file("new.txt", "n")])
        .await
        .unwrap();
    assert_eq!(fixture.content(&used), None);
    assert!(fixture.content(&waiting).is_some());

    let reader = fixture.store.reader().unwrap();
    assert_eq!(
        reader.task_attachments(task.id).unwrap(),
        std::slice::from_ref(&used)
    );
    let removed = reader.stored_attachments(&[used.id]).unwrap_err();
    assert!(
        matches!(removed, Error::Attachment(AttachmentError::Removed(ref name)) if name == "used.txt"),
        "{removed:?}"
    );
}

#[tokio::test]
async fn content_younger_than_the_limit_stays() {
    let fixture = Fixture::new().await;
    let message = fixture
        .post("done", vec![file("a.txt", "a")])
        .await
        .unwrap();
    fixture
        .store
        .writer()
        .acknowledge_inbox_message(message.id)
        .await
        .unwrap();
    fixture.clock.advance_to(START_MS + CONTENT_KEPT_MS - 1);
    fixture
        .post("sweep", vec![file("b.txt", "b")])
        .await
        .unwrap();
    assert!(fixture.content(&attached(&message)[0]).is_some());
}

#[tokio::test]
async fn a_message_without_files_reads_as_before() {
    let fixture = Fixture::new().await;
    fixture.post("plain", Vec::new()).await.unwrap();
    let raw = rusqlite::Connection::open(fixture.dir.path().join("crewdeck.db")).unwrap();
    let body: String = raw
        .query_row("SELECT body FROM inbox_messages", [], |row| row.get(0))
        .unwrap();
    assert!(!body.contains("attachments"), "{body}");
    assert_eq!(MessageContent::from("plain").attachments, Vec::new());
    assert_eq!(SCHEMA_VERSION, 27);
}

#[tokio::test]
async fn a_failing_clean_up_stops_neither_the_start_nor_a_message() {
    let fixture = Fixture::new().await;
    let message = fixture
        .post("done", vec![file("old.txt", "old")])
        .await
        .unwrap();
    let old = attached(&message).remove(0);
    fixture
        .store
        .writer()
        .acknowledge_inbox_message(message.id)
        .await
        .unwrap();
    fixture.store.close().await;
    let path = fixture.dir.path().join("crewdeck.db");
    let raw = |sql: &str| {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    };
    raw("CREATE TRIGGER no_clean_up BEFORE UPDATE ON attachments
         BEGIN SELECT RAISE(ABORT, 'no space left'); END");
    fixture.clock.advance_to(START_MS + CONTENT_KEPT_MS);

    let store = open(fixture.dir.path(), &fixture.clock);
    let fixture = Fixture { store, ..fixture };
    fixture.post("still sent", Vec::new()).await.unwrap();
    assert_eq!(fixture.inbox().len(), 1);
    assert!(fixture.content(&old).is_some());

    raw("DROP TRIGGER no_clean_up");
    fixture.post("sweep", Vec::new()).await.unwrap();
    assert_eq!(fixture.content(&old), None);
}

#[tokio::test]
async fn a_task_keeps_files_up_to_its_total_limit_and_no_more() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let mut ids: Vec<AttachmentId> = Vec::new();
    let mut origin = None;
    for _ in 0..TASK_MAX_BYTES / 10_000_000 {
        let files = [3_400_000, 3_300_000, 3_300_000].map(|size| file("shot.png", picture(size)));
        let message = fixture.post("pictures", files.into()).await.unwrap();
        ids.extend(attached(&message).iter().map(|file| file.id));
        origin.get_or_insert(message.id);
    }
    let last = fixture
        .post("one more", vec![file("last.txt", "x")])
        .await
        .unwrap();
    let create = |title: &'static str, chosen: Vec<AttachmentId>| {
        writer.create_task_from_message(
            fixture.project,
            title,
            "brief",
            origin.unwrap(),
            Some(chosen),
        )
    };
    let (task, _) = create("full", ids.clone()).await.unwrap();
    create("full", ids.clone()).await.unwrap();

    let extra = attached(&last)[0].id;
    let refused = create("full", vec![extra]).await.unwrap_err();
    assert!(
        matches!(refused, Error::Attachment(AttachmentError::TaskTooLarge(size)) if size == TASK_MAX_BYTES + 1),
        "{refused:?}"
    );
    assert!(
        refused.to_string().contains("at most 50.0 MB for one task"),
        "{refused}"
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.task_attachments(task.id).unwrap().len(), ids.len());

    ids.push(extra);
    assert!(create("too much", ids).await.is_err());
    assert_eq!(reader.tasks(fixture.project).unwrap().len(), 1);
}

const MOVING_PICTURES: [(&str, &[u8]); 3] = [
    ("moving.png", include_bytes!("pictures/moving.png")),
    ("moving.gif", include_bytes!("pictures/moving.gif")),
    ("moving.webp", include_bytes!("pictures/moving.webp")),
];

fn pictures() -> Vec<(ImageFormat, Vec<u8>)> {
    let mut noise = 1_u32;
    let drawn = DynamicImage::ImageRgb8(RgbImage::from_fn(64, 64, |_, _| {
        noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let [_, red, green, blue] = noise.to_be_bytes();
        Rgb([red, green, blue])
    }));
    [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::Gif,
        ImageFormat::WebP,
    ]
    .into_iter()
    .map(|format| {
        let mut content = Cursor::new(Vec::new());
        drawn.write_to(&mut content, format).unwrap();
        (format, content.into_inner())
    })
    .collect()
}

#[test]
fn a_whole_picture_is_accepted_and_a_damaged_one_is_refused() {
    let refused = |content: &[u8]| {
        matches!(
            check_attachment("shot.png", content),
            Err(AttachmentError::Damaged(name)) if name == "shot.png"
        )
    };
    let mut accepted = Vec::new();
    for (format, content) in pictures() {
        assert!(check_attachment("shot", &content).is_ok(), "{format:?}");
        let with_trailer = [&content, b"\xff\xda\xff\xe1trailer".as_slice()].concat();
        assert!(
            check_attachment("shot", &with_trailer).is_ok(),
            "{format:?}"
        );
        for part in [20, content.len() / 2, content.len() * 9 / 10] {
            if !refused(&content[..part]) {
                accepted.push((format, part, content.len()));
            }
        }
    }
    assert_eq!(accepted, []);
    assert!(refused(b"\x89PNG\r\n\x1a\n\0filler bytes"));
}

#[test]
fn a_moving_picture_cut_after_its_first_frame_is_refused() {
    for (name, content) in MOVING_PICTURES {
        assert!(check_attachment(name, content).is_ok(), "{name}");
        let with_trailer = [content, b"trailer".as_slice()].concat();
        assert!(check_attachment(name, &with_trailer).is_ok(), "{name}");
        let accepted: Vec<usize> = (20..content.len())
            .filter(|part| {
                !matches!(
                    check_attachment(name, &content[..*part]),
                    Err(AttachmentError::Damaged(_))
                )
            })
            .collect();
        assert_eq!(accepted, [0; 0], "{name} of {} bytes", content.len());
    }
}

#[test]
fn a_gif_without_a_frame_is_refused() {
    let empty = b"GIF89a\x01\0\x01\0\0\0\0;";
    let with_trailer = [empty, b"trailer".as_slice()].concat();
    for content in [empty.as_slice(), &with_trailer] {
        assert!(matches!(
            check_attachment("empty.gif", content),
            Err(AttachmentError::Damaged(_))
        ));
    }
}

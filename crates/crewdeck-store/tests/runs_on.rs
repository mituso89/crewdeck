#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_store::{AttachmentFile, Error, Store};
use crewdeck_types::{
    AgentKind, CareLevel, ComputerId, CopiedCheck, CopiedSecondTarget, CopiedTickets, FinishMode,
    ProjectCopy, ProjectId, RequestId, WorkerLocation,
};
use tempfile::TempDir;

fn store() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    (dir, store)
}

fn copy() -> ProjectCopy {
    ProjectCopy {
        name: "harbor".to_owned(),
        care: CareLevel::Quick,
        worker_location: WorkerLocation::Cloud,
        reviewer_model: Some("opus".to_owned()),
        claude_builder_model: Some("sonnet".to_owned()),
        crew_agent: AgentKind::Devin,
        finish_mode: FinishMode::PullRequest,
        share_cards: true,
        second_target: Some(CopiedSecondTarget {
            branch: "test/integration".to_owned(),
            first_draft: true,
            first_label: Some("bug".to_owned()),
            first_assignee: None,
        }),
        tickets: Some(CopiedTickets {
            organization: "example".to_owned(),
            azure_project: "Shop".to_owned(),
            send_comments: true,
        }),
        checks: vec![
            CopiedCheck {
                command: "cargo test".to_owned(),
                minutes: 30,
            },
            CopiedCheck {
                command: "npm run \"my check\"".to_owned(),
                minutes: 5,
            },
        ],
        remembered_commands: vec!["cargo build".to_owned(), "npm test".to_owned()],
        directions: vec![
            "Small commits".to_owned(),
            "Ask about the schema".to_owned(),
        ],
    }
}

#[tokio::test]
async fn a_placed_project_takes_everything_that_was_copied() {
    let (_here_dir, here) = store();
    let (_there_dir, there) = store();
    let first = here
        .writer()
        .place_project("harbor".to_owned(), "/here".to_owned(), Some(copy()))
        .await
        .unwrap();
    let leaving = here.reader().unwrap().leaving_project(first.id).unwrap();
    assert_eq!(leaving.copy, copy());
    assert_eq!(
        (leaving.open_tasks, leaving.hooks, leaving.schedules),
        (0, 0, 0)
    );

    let placed = there
        .writer()
        .place_project(
            leaving.copy.name.clone(),
            "/there".to_owned(),
            Some(leaving.copy),
        )
        .await
        .unwrap();
    assert_eq!(placed.repo_path, "/there");
    let arrived = there.reader().unwrap().leaving_project(placed.id).unwrap();
    assert_eq!(arrived.copy, copy());
}

#[tokio::test]
async fn a_project_that_comes_back_takes_the_copy_and_not_its_old_settings() {
    let (_dir, store) = store();
    let writer = store.writer();
    let old = writer.create_project("harbor", "/repo").await.unwrap();
    writer
        .add_direction(Some(old.id), "Old rule")
        .await
        .unwrap();
    writer
        .add_direction(None, "For all projects")
        .await
        .unwrap();
    writer.remove_project(old.id).await.unwrap();

    let back = writer
        .place_project("harbor".to_owned(), "/repo".to_owned(), Some(copy()))
        .await
        .unwrap();
    assert_eq!(back.id, old.id);
    let reader = store.reader().unwrap();
    assert_eq!(reader.leaving_project(back.id).unwrap().copy, copy());
    assert_eq!(reader.directions().unwrap().len(), 3);
}

#[tokio::test]
async fn a_copy_that_cannot_be_taken_whole_leaves_no_project() {
    let (_dir, store) = store();
    let wrong = [
        ProjectCopy {
            remembered_commands: vec!["rm -rf /".to_owned(), "git push".to_owned()],
            ..copy()
        },
        ProjectCopy {
            checks: vec![CopiedCheck {
                command: "a && b".to_owned(),
                minutes: 1,
            }],
            ..copy()
        },
        ProjectCopy {
            crew_agent: AgentKind::Claude,
            ..copy()
        },
    ];
    for copy in wrong {
        store
            .writer()
            .place_project("harbor".to_owned(), "/repo".to_owned(), Some(copy))
            .await
            .unwrap_err();
        assert!(store.reader().unwrap().projects().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_folder_that_is_a_project_already_is_refused() {
    let (_dir, store) = store();
    let writer = store.writer();
    writer.create_project("harbor", "/repo").await.unwrap();
    let again = writer
        .place_project("harbor".to_owned(), "/repo".to_owned(), Some(copy()))
        .await;
    assert!(matches!(again, Err(Error::ProjectAlreadyAdded(_))));
}

async fn keep(store: &Store, computer: ComputerId, text: &str) -> RequestId {
    let id = RequestId::new();
    let file = AttachmentFile {
        name: "notes/log.txt".to_owned(),
        content: b"line".to_vec(),
    };
    store
        .writer()
        .keep_waiting_message(id, computer, ProjectId::new(), text.to_owned(), vec![file])
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn messages_wait_in_order_over_a_restart_until_they_are_removed() {
    let (dir, store) = store();
    let computer = store
        .writer()
        .add_computer("box".to_owned(), "box".to_owned())
        .await
        .unwrap();
    let first = keep(&store, computer.id, "first").await;
    let second = keep(&store, computer.id, "second").await;
    store
        .writer()
        .stop_waiting_message(second, "the project is gone".to_owned())
        .await
        .unwrap();
    drop(store);

    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let reader = store.reader().unwrap();
    let waiting = reader.waiting_messages().unwrap();
    let shown = waiting
        .iter()
        .map(|message| {
            (
                message.id,
                message.text.as_str(),
                message.problem.as_deref(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        shown,
        [
            (first, "first", None),
            (second, "second", Some("the project is gone"))
        ]
    );
    assert_eq!(waiting[0].files, ["log.txt"]);
    assert_eq!(
        reader.waiting_message_files(first).unwrap()[0].content,
        b"line"
    );

    assert!(store.writer().remove_waiting_message(first).await.unwrap());
    assert!(!store.writer().remove_waiting_message(first).await.unwrap());
    assert_eq!(reader.waiting_messages().unwrap().len(), 1);
    store.writer().remove_computer(computer.id).await.unwrap();
    assert!(reader.waiting_messages().unwrap().is_empty());
}

#[tokio::test]
async fn an_empty_message_or_a_file_that_cannot_be_sent_does_not_wait() {
    let (_dir, store) = store();
    let computer = store
        .writer()
        .add_computer("box".to_owned(), "box".to_owned())
        .await
        .unwrap();
    let broken = AttachmentFile {
        name: "a.pdf".to_owned(),
        content: b"%PDF-1.7\n\xe2\xe3".to_vec(),
    };
    for (text, files) in [(" ", Vec::new()), ("look", vec![broken])] {
        let writer = store.writer();
        let kept = writer.keep_waiting_message(
            RequestId::new(),
            computer.id,
            ProjectId::new(),
            text.to_owned(),
            files,
        );
        kept.await.unwrap_err();
    }
    assert!(
        store
            .reader()
            .unwrap()
            .waiting_messages()
            .unwrap()
            .is_empty()
    );
}

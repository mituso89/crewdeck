use std::sync::Arc;

use crewdeck_store::{AttachmentFile, NewAgentSession, SCHEMA_VERSION, Store, schema_version_of};
use crewdeck_types::{
    AgentKind, AgentSessionId, CardShape, DecisionOption, InboxMessageBody, InboxRecipient,
    ManualClock, MissedKind, ProjectId, RequestId, SessionRole, SessionState, WorkerLocation,
};

#[tokio::test]
async fn a_copy_is_a_whole_database_that_can_be_read_while_the_first_one_is_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let writer = store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    let copy = dir.path().join("copy.db");
    store.copy_to(&copy).unwrap();
    writer.create_task(project.id, "later", "").await.unwrap();

    assert_eq!(schema_version_of(&copy).unwrap(), SCHEMA_VERSION);
    let copied = Store::open(&copy).unwrap();
    let reader = copied.reader().unwrap();
    assert_eq!(reader.projects().unwrap(), [project]);
    assert!(reader.all_tasks().unwrap().is_empty());
}

#[tokio::test]
async fn only_what_came_after_the_copy_counts_as_missed() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(100));
    let clock_of_store = Arc::<ManualClock>::clone(&clock);
    let store = Store::open_with_clock(dir.path().join("crewdeck.db"), clock_of_store).unwrap();
    let writer = store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    let known = writer.create_task(project.id, "known", "").await.unwrap();
    let shape = CardShape::Decision {
        options: vec![DecisionOption {
            id: "yes".to_owned(),
            label: "Yes".to_owned(),
            recommended: false,
        }],
        answer: None,
        expired_at_ms: None,
    };
    let old = writer
        .emit_card(known.id, "An old card", "<p>body</p>", shape.clone())
        .await
        .unwrap();
    writer
        .post_user_message(project.id, "before")
        .await
        .unwrap();
    assert!(
        store
            .reader()
            .unwrap()
            .missed_since(100)
            .unwrap()
            .is_empty()
    );

    clock.advance_to(200);
    writer
        .emit_card(known.id, "A new card", "<p>body</p>", shape)
        .await
        .unwrap();
    clock.advance_to(250);
    let note = Some("soon".to_owned());
    writer.answer_decision(old.id, "yes", note).await.unwrap();
    clock.advance_to(300);
    let long = format!("after\n{}", "x".repeat(500));
    writer.post_user_message(project.id, &long).await.unwrap();
    clock.advance_to(400);
    writer.create_task(project.id, "new", "").await.unwrap();

    let missed = store.reader().unwrap().missed_since(100).unwrap();
    let kinds: Vec<_> = missed
        .iter()
        .map(|missed| (missed.at_ms, missed.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            (200, MissedKind::Card),
            (250, MissedKind::Card),
            (300, MissedKind::Message),
            (400, MissedKind::Task)
        ]
    );
    assert_eq!(missed[0].task_key, Some(project.task_key(known.number)));
    assert_eq!(missed[1].text, "An old card - answer: Yes (soon)");
    assert!(missed[2].text.starts_with("after xxx") && missed[2].text.len() < 250);
}

#[tokio::test]
async fn a_message_that_still_waits_for_another_computer_is_named_as_missed_whatever_its_age() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let writer = store.writer();
    let studio = writer.add_computer("studio".into(), "studio".into());
    let studio = studio.await.unwrap().id;
    let file = AttachmentFile {
        name: "log.txt".to_owned(),
        content: b"line".to_vec(),
    };
    let sent = RequestId::new();
    for (id, text, files) in [
        (RequestId::new(), "fix ticket 4312", vec![]),
        (RequestId::new(), "", vec![file]),
        (sent, "this one arrives", vec![]),
    ] {
        writer
            .keep_waiting_message(id, studio, ProjectId::new(), text.to_owned(), files)
            .await
            .unwrap();
    }
    writer.remove_waiting_message(sent).await.unwrap();

    let copy = dir.path().join("copy.db");
    store.copy_to(&copy).unwrap();
    let held = Store::open(copy).unwrap();
    let held = held.reader().unwrap().held_messages().unwrap();
    let missed = store.reader().unwrap().missed_since(i64::MAX).unwrap();
    assert_eq!(held, missed);
    let named: Vec<_> = missed
        .iter()
        .map(|missed| (missed.kind, missed.text.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            (
                MissedKind::Message,
                "Still waited for studio: fix ticket 4312"
            ),
            (MissedKind::Message, "Still waited for studio: log.txt"),
        ]
    );
}

#[tokio::test]
async fn taken_over_work_has_no_old_sessions_and_no_folders_yet() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let writer = store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    let task = writer.create_task(project.id, "work", "").await.unwrap();
    let session_id = AgentSessionId::new();
    writer
        .record_session(
            NewAgentSession {
                id: session_id,
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("swe-2-1-medium".to_owned()),
                mode: None,
                acp_session_id: "there".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: WorkerLocation::Local,
            },
            "go on",
        )
        .await
        .unwrap();

    let folder = "/data/no-folder-yet".to_owned();
    writer.begin_as_taken_over(3, folder).await.unwrap();
    let reader = store.reader().unwrap();
    assert_eq!(reader.take_over_number().unwrap(), 3);
    assert!(reader.open_sessions().unwrap().is_empty());
    let session = reader.session(session_id).unwrap().unwrap();
    assert_eq!(session.state, SessionState::Closed);
    let told = reader
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert!(told.iter().any(|message| matches!(
        &message.body,
        InboxMessageBody::SessionDied { session_id: died, reason }
            if *died == session_id && reason.contains("spawn_crewmate")
    )));
    let path = reader.projects().unwrap().remove(0).repo_path;
    assert_eq!(path, format!("/data/no-folder-yet/{}", project.id));

    let other = writer
        .create_project("other", "/repos/other")
        .await
        .unwrap();
    let used = writer.set_project_folder(project.id, "/repos/other".to_owned());
    assert!(used.await.unwrap_err().to_string().contains("other"));
    let folder = "/repos/here".to_owned();
    writer.set_project_folder(project.id, folder).await.unwrap();
    let projects = store.reader().unwrap().projects().unwrap();
    assert_eq!(projects[0].repo_path, "/repos/here");
    assert_eq!(projects[1], other);
}

#[tokio::test]
async fn taking_over_twice_gives_each_computer_its_own_name_and_frees_the_address() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let writer = store.writer();
    let mut names = Vec::new();
    for _ in 0..2 {
        let name = "mac-mini".to_owned();
        let computer = writer
            .add_computer(name.clone(), name.clone())
            .await
            .unwrap();
        writer.keep_copy_of(computer.id).await.unwrap();
        let taken = writer.record_take_over(computer.id, 1, name).await.unwrap();
        names.push(taken.name);
        writer.drop_copy_of(computer.id).await.unwrap();
    }
    assert_eq!(names, ["mac-mini (taken over)", "mac-mini (taken over 2)"]);
    assert_eq!(store.reader().unwrap().kept_copies().unwrap().len(), 2);
}

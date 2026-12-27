use crewdeck_store::{Error, Store};
use crewdeck_types::{ServiceKey, ServiceKeyId};
use rusqlite::Connection;

#[tokio::test]
async fn service_keys_are_listed_replaced_and_deleted_across_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let store = Store::open(&path).unwrap();
    let writer = store.writer();
    let mut added = Vec::new();
    for name in ["Outreach", "Personal"] {
        let key = ServiceKey {
            id: ServiceKeyId::new(),
            service: "Azure DevOps".to_owned(),
            name: name.to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 2_000,
            only_in_memory: None,
        };
        assert_eq!(writer.add_service_key(key.clone()).await.unwrap(), key);
        added.push(key);
    }
    let replaced = writer.mark_service_key_replaced(added[1].id).await.unwrap();
    assert_eq!(replaced.created_at_ms, added[1].created_at_ms);
    assert!(replaced.updated_at_ms > added[1].updated_at_ms);
    store.close().await;

    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.reader().unwrap().service_keys().unwrap(),
        [added[0].clone(), replaced]
    );
    store
        .writer()
        .delete_service_key(added[0].id)
        .await
        .unwrap();
    let left = store.reader().unwrap().service_keys().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, added[1].id);
}

#[tokio::test]
async fn an_unknown_service_key_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let id = ServiceKeyId::new();
    for result in [
        store.reader().unwrap().service_key(id).map(|_| ()),
        store.writer().delete_service_key(id).await,
        store
            .writer()
            .mark_service_key_replaced(id)
            .await
            .map(|_| ()),
    ] {
        assert!(matches!(result, Err(Error::NotFound { .. })), "{result:?}");
    }
}

#[tokio::test]
async fn the_table_has_room_for_names_and_dates_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    Store::open(&path).unwrap().close().await;
    let conn = Connection::open(&path).unwrap();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('service_keys')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        columns,
        [
            "seq",
            "id",
            "service",
            "name",
            "created_at_ms",
            "updated_at_ms"
        ]
    );
}

#[tokio::test]
async fn a_database_from_before_service_keys_opens_with_its_rows_and_keeps_a_key() {
    const BEFORE: [&str; 31] = [
        include_str!("../migrations/0001_initial.sql"),
        include_str!("../migrations/0002_inbox.sql"),
        include_str!("../migrations/0003_ui.sql"),
        include_str!("../migrations/0004_crew_sessions.sql"),
        include_str!("../migrations/0005_decision_expiry.sql"),
        include_str!("../migrations/0006_settings.sql"),
        include_str!("../migrations/0007_first_mate.sql"),
        include_str!("../migrations/0008_first_mate_cards.sql"),
        include_str!("../migrations/0009_first_mate_reply.sql"),
        include_str!("../migrations/0010_waiting_decisions.sql"),
        include_str!("../migrations/0011_card_resume.sql"),
        include_str!("../migrations/0012_card_purpose.sql"),
        include_str!("../migrations/0013_recovery.sql"),
        include_str!("../migrations/0014_first_mate_prompt_done.sql"),
        include_str!("../migrations/0015_review.sql"),
        include_str!("../migrations/0016_session_model_identity.sql"),
        include_str!("../migrations/0017_assistant.sql"),
        include_str!("../migrations/0018_keyboard.sql"),
        include_str!("../migrations/0019_key_hints_shown.sql"),
        include_str!("../migrations/0020_schedules.sql"),
        include_str!("../migrations/0021_worker_location.sql"),
        include_str!("../migrations/0022_project_crew_agent.sql"),
        include_str!("../migrations/0023_notify_and_stay_awake.sql"),
        include_str!("../migrations/0024_directions.sql"),
        include_str!("../migrations/0025_attachments.sql"),
        include_str!("../migrations/0026_remembered_commands.sql"),
        include_str!("../migrations/0027_assistant_agent.sql"),
        include_str!("../migrations/0028_project_finish_mode.sql"),
        include_str!("../migrations/0029_claude_models.sql"),
        include_str!("../migrations/0030_merge_batches.sql"),
        include_str!("../migrations/0031_card_shares.sql"),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let old = Connection::open(&path).unwrap();
    for migration in BEFORE {
        old.execute_batch(migration).unwrap();
    }
    old.pragma_update(None, "user_version", 31).unwrap();
    old.execute_batch(
        "INSERT INTO projects (id, name, repo_path, share_cards, created_at_ms)
         VALUES ('018f3f3c-7f42-7000-8000-000000000001', 'harbor', '/repos/harbor', 1, 1);",
    )
    .unwrap();
    drop(old);

    let store = Store::open(&path).unwrap();
    let key = ServiceKey {
        id: ServiceKeyId::new(),
        service: "Azure DevOps".to_owned(),
        name: "Outreach".to_owned(),
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        only_in_memory: None,
    };
    store.writer().add_service_key(key.clone()).await.unwrap();

    let reader = store.reader().unwrap();
    assert_eq!(reader.service_keys().unwrap(), [key]);
    let project = reader.projects().unwrap().remove(0);
    assert_eq!(project.name, "harbor");
    assert!(project.share_cards);
}

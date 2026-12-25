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

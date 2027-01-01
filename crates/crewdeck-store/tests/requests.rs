use crewdeck_store::{RequestStart, Store};
use crewdeck_types::{DeviceId, RequestId};

#[tokio::test]
async fn a_request_number_is_new_only_once_for_each_device() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let writer = store.writer();
    let (laptop, phone) = (DeviceId::new(), DeviceId::new());
    let id = RequestId::new();

    assert_eq!(
        writer.start_request(laptop, id).await.unwrap(),
        RequestStart::New
    );
    assert_eq!(
        writer.start_request(laptop, id).await.unwrap(),
        RequestStart::LeftOpen
    );
    assert_eq!(
        writer.start_request(phone, id).await.unwrap(),
        RequestStart::New
    );

    writer.finish_request(laptop, id).await.unwrap();
    assert_eq!(
        writer.start_request(laptop, id).await.unwrap(),
        RequestStart::Done
    );
    assert_eq!(
        writer.start_request(phone, id).await.unwrap(),
        RequestStart::LeftOpen
    );
    store.close().await;
}

#[tokio::test]
async fn a_freed_number_is_new_again_but_a_done_one_stays_done() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let writer = store.writer();
    let device = DeviceId::new();
    let (failed, done) = (RequestId::new(), RequestId::new());
    writer.start_request(device, failed).await.unwrap();
    writer.start_request(device, done).await.unwrap();
    writer.finish_request(device, done).await.unwrap();

    writer.free_request(device, failed).await.unwrap();
    writer.free_request(device, done).await.unwrap();

    assert_eq!(
        writer.start_request(device, failed).await.unwrap(),
        RequestStart::New
    );
    assert_eq!(
        writer.start_request(device, done).await.unwrap(),
        RequestStart::Done
    );
    store.close().await;
}

#[tokio::test]
async fn keeping_a_request_number_does_not_announce_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let changes = store.subscribe_changes();
    let (device, id) = (DeviceId::new(), RequestId::new());

    store.writer().start_request(device, id).await.unwrap();
    store.writer().finish_request(device, id).await.unwrap();
    assert!(!changes.has_changed().unwrap());

    store.writer().set_let_computers_in(true).await.unwrap();
    assert!(changes.has_changed().unwrap());
    assert!(store.reader().unwrap().settings().unwrap().let_computers_in);
    store.close().await;
}

#[tokio::test]
async fn the_task_list_of_the_snapshot_has_no_briefs() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let writer = store.writer();
    let project = writer.create_project("harbor", "/harbor").await.unwrap();
    let task = writer
        .create_task(project.id, "Fix sync", "a long brief of the task")
        .await
        .unwrap();

    let reader = store.reader().unwrap();
    let snapshot = reader.snapshot().unwrap();
    assert_eq!(snapshot.tasks[0].id, task.id);
    assert_eq!(snapshot.tasks[0].title, "Fix sync");
    let sent = serde_json::to_string(&snapshot).unwrap();
    assert!(!sent.contains("a long brief"), "{sent}");
    assert_eq!(reader.all_tasks().unwrap(), std::slice::from_ref(&task));
    let record = reader.task_record(task.id).unwrap().unwrap();
    assert_eq!(record.task.brief, "a long brief of the task");
    store.close().await;
}

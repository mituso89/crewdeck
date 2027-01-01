#[expect(
    dead_code,
    reason = "the forge tests use more of this scripted server than these tests"
)]
#[path = "../../crewdeck-forge/tests/support/azure_tickets.rs"]
mod azure_tickets;

use std::sync::Arc;

use azure_tickets::{FakeTickets, PROJECT, TICKET_TOKEN};
use crewdeck_core::{remove_ticket_settings, set_ticket_settings};
use crewdeck_store::Store;
use crewdeck_types::{Keys, ProjectId, SetTicketSettings};

fn input(project_id: ProjectId, address: &str) -> SetTicketSettings {
    SetTicketSettings {
        project_id,
        address: address.to_owned(),
        send_comments: false,
    }
}

#[tokio::test]
async fn the_azure_devops_project_is_saved_only_when_its_tickets_can_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
    let created = store.writer().create_project("shop", "/repos/shop").await;
    let project = created.unwrap().id;
    let server = FakeTickets::start().await;
    let address = format!("https://{}/My%20Shop", server.organization);
    let refused = async |keys: &Keys, address: &str| {
        let saved = set_ticket_settings(&store, keys.clone(), input(project, address)).await;
        saved.unwrap_err().message
    };

    let message = refused(&Keys::default(), &address).await;
    assert!(message.contains("Settings > Code hosts first"), "{message}");

    let keys = server.connect(&store).await;
    let message = refused(&keys, &server.organization).await;
    assert!(message.contains("names no project"), "{message}");
    server.board().accepts_token = false;
    let message = refused(&keys, &address).await;
    assert!(message.contains("Work Items: Read & write"), "{message}");
    assert!(!message.contains(TICKET_TOKEN), "{message}");
    server.board().accepts_token = true;

    let saved = set_ticket_settings(&store, keys, input(project, &address)).await;
    let saved = saved.unwrap();
    assert_eq!(saved.organization, server.organization);
    assert_eq!(saved.azure_project, PROJECT);
    remove_ticket_settings(&store, project).await.unwrap();
    assert_eq!(store.reader().unwrap().ticket_settings().unwrap(), []);
}

#[tokio::test]
async fn sending_comments_by_itself_is_turned_off_without_azure_devops() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
    let created = store.writer().create_project("shop", "/repos/shop").await;
    let project = created.unwrap().id;
    let server = FakeTickets::start().await;
    let keys = server.connect(&store).await;
    let address = format!("{}/My%20Shop", server.organization);
    let set = async |keys: &Keys, address: &str, send_comments: bool| {
        let input = SetTicketSettings {
            send_comments,
            ..input(project, address)
        };
        set_ticket_settings(&store, keys.clone(), input).await
    };
    let sends = || store.reader().unwrap().ticket_settings().unwrap()[0].send_comments;

    set(&keys, &address, true).await.unwrap();
    server.board().answers_reads = false;
    set(&keys, &address, false).await.unwrap();
    assert!(!sends());
    set(&keys, &address, true).await.unwrap_err();
    assert!(!sends());

    server.board().answers_reads = true;
    set(&keys, &address, true).await.unwrap();
    let hosts = store.reader().unwrap().code_hosts().unwrap();
    let deleted = store.writer().delete_code_host(hosts[0].id).await;
    deleted.unwrap();
    let other = format!("{}/Other", server.organization);
    set(&Keys::default(), &other, false).await.unwrap_err();
    assert!(sends());
    set(&Keys::default(), &address, false).await.unwrap();
    assert!(!sends());
}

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

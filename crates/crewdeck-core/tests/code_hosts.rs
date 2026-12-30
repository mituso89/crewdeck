#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use crewdeck_core::{CodeHosts, MemorySecretStore, ServiceKeys};
use crewdeck_store::Store;
use crewdeck_types::{CodeHostKind, CodeHostToken, KeyLink, KeySource, SaveCodeHost, SecretText};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    store: Arc<Store>,
    keys: Arc<ServiceKeys>,
    hosts: CodeHosts,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
    let secrets = Arc::new(MemorySecretStore::default());
    let keys = Arc::new(ServiceKeys::new(Arc::clone(&store), secrets));
    Fixture {
        hosts: CodeHosts::new(Arc::clone(&store), Arc::clone(&keys)),
        store,
        keys,
        _dir: dir,
    }
}

async fn user(headers: HeaderMap) -> (StatusCode, &'static str) {
    let token = headers.get("private-token");
    if token.is_some_and(|token| token == "first" || token == "second") {
        (StatusCode::OK, r#"{"username":"tester"}"#)
    } else {
        (
            StatusCode::UNAUTHORIZED,
            r#"{"message":"401 Unauthorized"}"#,
        )
    }
}

async fn server(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

fn input(address: &str, token: &str) -> SaveCodeHost {
    SaveCodeHost {
        kind: CodeHostKind::GitLab,
        address: address.to_owned(),
        token: SecretText::new(token.to_owned()),
    }
}

async fn repositories(headers: HeaderMap) -> (StatusCode, &'static str) {
    let sign_in = headers.get("authorization");
    if sign_in.is_some_and(|sign_in| sign_in == "Basic OmZpcnN0") {
        (StatusCode::OK, r#"{"count":0,"value":[]}"#)
    } else {
        (StatusCode::UNAUTHORIZED, "")
    }
}

fn link(address: &str) -> KeyLink {
    KeyLink {
        service: "GitLab".to_owned(),
        name: address.to_owned(),
    }
}

#[tokio::test]
async fn a_server_is_added_changed_and_removed_with_its_token() {
    let fixture = fixture();
    let address = server(Router::new().route("/api/v4/user", get(user))).await;
    assert!(fixture.hosts.list().await.unwrap().is_empty());

    fixture
        .hosts
        .save(input(&format!("{address}/"), " first\n"))
        .await
        .unwrap();
    let list = fixture.hosts.list().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].address, address);
    assert!(matches!(list[0].token, CodeHostToken::Saved { .. }));
    let saved = async || fixture.keys.key(&link(&address)).await.unwrap();
    assert_eq!(saved().await.reveal(), "first");

    fixture.hosts.save(input(&address, "second")).await.unwrap();
    let changed = fixture.hosts.list().await.unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].id, list[0].id);
    assert_eq!(saved().await.reveal(), "second");
    assert_eq!(fixture.keys.list().await.unwrap().len(), 1);

    let key = fixture.keys.list().await.unwrap()[0].id;
    fixture.keys.delete(key).await.unwrap();
    let without = fixture.hosts.list().await.unwrap();
    assert_eq!(without[0].token, CodeHostToken::Missing);
    fixture.hosts.save(input(&address, "first")).await.unwrap();
    assert_eq!(saved().await.reveal(), "first");

    fixture.hosts.remove(list[0].id).await.unwrap();
    assert!(fixture.hosts.list().await.unwrap().is_empty());
    assert!(fixture.keys.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn nothing_is_saved_when_the_server_or_the_token_is_wrong() {
    let fixture = fixture();
    let gitlab = server(Router::new().route("/api/v4/user", get(user))).await;
    let website = server(Router::new().fallback(async || "<html>hello</html>")).await;
    let empty = server(Router::new()).await;
    let cases = [
        (
            gitlab.as_str(),
            "wrong",
            "does not accept this access token",
        ),
        (gitlab.as_str(), "  ", "write the access token first"),
        (
            website.as_str(),
            "first",
            "does not answer like a GitLab server",
        ),
        (
            empty.as_str(),
            "first",
            "does not answer like a GitLab server",
        ),
        ("http://127.0.0.1:1", "first", "GitLab could not be reached"),
        ("http://gitlab.example.test", "first", "only over https"),
        ("github.com", "first", "needs no token here"),
    ];
    for (address, token, reason) in cases {
        let error = fixture.hosts.save(input(address, token)).await.unwrap_err();
        assert!(error.message.contains(reason), "{}", error.message);
    }
    assert!(fixture.hosts.list().await.unwrap().is_empty());
    assert!(fixture.keys.list().await.unwrap().is_empty());
    let hosts = fixture.store.reader().unwrap().code_hosts().unwrap();
    assert!(hosts.is_empty());
}

#[tokio::test]
async fn an_azure_devops_organization_is_added_with_a_token_that_works() {
    let fixture = fixture();
    let route = "/{organization}/_apis/git/repositories";
    let server_address = server(Router::new().route(route, get(repositories))).await;
    let organization = |server: &str| {
        let port = server.rsplit(':').next().unwrap();
        format!("dev.azure.com/scripted-{port}")
    };
    let known = organization(&server_address);
    let unknown = organization(&server(Router::new()).await);
    let on_this_computer = format!("{server_address}/example");
    let input = |address: &str, token: &str| SaveCodeHost {
        kind: CodeHostKind::AzureDevOps,
        ..input(address, token)
    };
    let how = "write it like dev.azure.com/my-organization";
    for (address, token, reason) in [
        (known.as_str(), "wrong", "does not accept this access token"),
        (&unknown, "first", "Azure DevOps has no organization at"),
        ("dev.azure.com/", "first", how),
        (&on_this_computer, "first", how),
    ] {
        let error = fixture.hosts.save(input(address, token)).await.unwrap_err();
        assert!(error.message.contains(reason), "{}", error.message);
    }
    assert!(fixture.hosts.list().await.unwrap().is_empty());

    fixture
        .hosts
        .save(input(
            &format!(
                "https://{}/Shop/_git/web",
                known.replace("scripted", "Scripted")
            ),
            "first",
        ))
        .await
        .unwrap();

    let list = fixture.hosts.list().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].kind, CodeHostKind::AzureDevOps);
    assert_eq!(list[0].address, known);
    let link = KeyLink {
        service: "Azure DevOps".to_owned(),
        name: list[0].address.clone(),
    };
    assert_eq!(fixture.keys.key(&link).await.unwrap().reveal(), "first");
}

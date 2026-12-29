#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::Arc;

use crewdeck_core::{Hooks, MemorySecretStore, ServiceKeys};
use crewdeck_store::Store;
use crewdeck_types::{AddHook, HookEvent, HookKind, SecretText, SetHookEnabled};
use tempfile::TempDir;

const ADDRESS: &str = "https://hooks.example.test/T0/top-secret";

struct Fixture {
    dir: TempDir,
    store: Arc<Store>,
    keys: Arc<ServiceKeys>,
    hooks: Hooks,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let store = Arc::new(Store::open(data.join("crewdeck.db")).unwrap());
        let secrets = Arc::new(MemorySecretStore::default());
        let keys = Arc::new(ServiceKeys::new(Arc::clone(&store), secrets));
        let hooks = Hooks::new(Arc::clone(&store), Arc::clone(&keys), &data);
        Self {
            dir,
            store,
            keys,
            hooks,
        }
    }

    async fn key_names(&self) -> Vec<String> {
        let keys = self.keys.list().await.unwrap();
        keys.into_iter()
            .map(|key| format!("{}: {}", key.service, key.name))
            .collect()
    }

    async fn refusal(&self, input: AddHook) -> String {
        self.hooks.add(input).await.err().unwrap().to_string()
    }
}

fn webhook(kind: HookKind) -> AddHook {
    AddHook {
        name: "My  service".to_owned(),
        project_id: None,
        kind,
        events: vec![HookEvent::CardWaiting],
        address: Some(SecretText::new(ADDRESS.to_owned())),
        command: None,
    }
}

fn program(command: &[&str]) -> AddHook {
    AddHook {
        address: None,
        command: Some(command.iter().map(|part| (*part).to_owned()).collect()),
        ..webhook(HookKind::Script)
    }
}

#[tokio::test]
async fn a_webhook_keeps_its_address_and_signing_key_in_the_key_store() {
    let fixture = Fixture::new();
    let added = fixture.hooks.add(webhook(HookKind::Webhook)).await.unwrap();
    assert!(added.signing_key.unwrap().starts_with("whsec_"));
    let shown = serde_json::to_string(&added.hooks).unwrap();
    assert!(
        !shown.contains("top-secret") && !shown.contains("whsec_"),
        "{shown}"
    );
    assert_eq!(added.hooks[0].name, "My service");
    assert_eq!(added.hooks[0].key_problem, None);
    let names = ["Webhook: My service", "Webhook signing key: My service"];
    assert_eq!(fixture.key_names().await, names);

    let hook_id = added.hook_id;
    let off = SetHookEnabled { hook_id, on: false };
    assert!(!fixture.hooks.set_enabled(off).await.unwrap()[0].enabled);
    assert!(fixture.hooks.delete(hook_id).await.unwrap().is_empty());
    assert!(fixture.key_names().await.is_empty());
}

#[tokio::test]
async fn a_key_the_user_already_has_is_left_alone() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let project = writer.create_project("harbor", "/harbor").await.unwrap();
    let first = fixture.hooks.add(webhook(HookKind::Slack)).await.unwrap();
    assert_eq!(first.signing_key, None);
    let second = AddHook {
        project_id: Some(project.id),
        ..webhook(HookKind::Slack)
    };
    fixture.hooks.add(second).await.unwrap();
    let names = ["Slack webhook: My service", "Slack webhook: My service 2"];
    assert_eq!(fixture.key_names().await, names);
    fixture.hooks.remove_project(project.id).await.unwrap();
    assert_eq!(fixture.key_names().await, names[..1]);
    assert_eq!(fixture.hooks.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_new_hook_never_takes_the_key_name_of_a_hook_whose_key_is_gone() {
    for kind in [HookKind::Slack, HookKind::Teams, HookKind::Webhook] {
        let fixture = Fixture::new();
        let writer = fixture.store.writer();
        let project = writer.create_project("harbor", "/harbor").await.unwrap();
        let in_project = || AddHook {
            project_id: Some(project.id),
            name: "my service".to_owned(),
            ..webhook(kind)
        };
        let old = fixture.hooks.add(webhook(kind)).await.unwrap().hook_id;
        let replaced = fixture.hooks.add(in_project()).await.unwrap().hook_id;
        for key in fixture.keys.list().await.unwrap() {
            fixture.keys.delete(key.id).await.unwrap();
        }
        fixture.hooks.delete(replaced).await.unwrap();

        let added = fixture.hooks.add(in_project()).await.unwrap();
        let problem = |id| {
            let hook = added.hooks.iter().find(|hook| hook.id == id).unwrap();
            hook.key_problem.clone()
        };
        assert!(problem(old).unwrap().contains("no longer saved"));
        assert_eq!(problem(added.hook_id), None);

        let left = fixture.hooks.delete(old).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].key_problem, None);
    }
}

#[tokio::test]
async fn a_refused_hook_leaves_no_key_behind() {
    let fixture = Fixture::new();
    fixture.hooks.add(webhook(HookKind::Teams)).await.unwrap();
    let taken = fixture.refusal(webhook(HookKind::Webhook)).await;
    assert!(taken.contains("already a hook named My service"), "{taken}");
    assert_eq!(fixture.key_names().await, ["Teams webhook: My service"]);
    let plain = AddHook {
        name: "plain".to_owned(),
        address: Some(SecretText::new("http://hooks.example.test/x".to_owned())),
        ..webhook(HookKind::Slack)
    };
    assert!(
        fixture
            .refusal(plain)
            .await
            .contains("must start with `https:`")
    );
    let missing = AddHook {
        address: None,
        ..webhook(HookKind::Slack)
    };
    assert!(fixture.refusal(missing).await.contains("paste the address"));
    assert_eq!(fixture.key_names().await.len(), 1);
}

#[tokio::test]
async fn a_hook_says_when_its_address_is_gone() {
    let fixture = Fixture::new();
    fixture.hooks.add(webhook(HookKind::Slack)).await.unwrap();
    let key = fixture.keys.list().await.unwrap().remove(0);
    fixture.keys.delete(key.id).await.unwrap();
    let problem = fixture.hooks.list().await.unwrap().remove(0).key_problem;
    assert!(problem.unwrap().contains("no longer saved"));
}

#[tokio::test]
async fn a_script_must_exist_and_lie_outside_the_project_folders() {
    let fixture = Fixture::new();
    let repo = fixture.dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let writer = fixture.store.writer();
    writer
        .create_project("repo", repo.to_string_lossy().into_owned())
        .await
        .unwrap();
    let inside = repo.join("tell");
    let outside = fixture.dir.path().join("tell");
    for path in [&inside, &outside] {
        std::fs::write(path, "").unwrap();
    }
    let inside = inside.to_str().unwrap();
    let outside = outside.to_str().unwrap();
    assert!(
        fixture
            .refusal(program(&[inside]))
            .await
            .contains("a crewmate could change it")
    );
    assert!(
        fixture
            .refusal(program(&["tell"]))
            .await
            .contains("full path")
    );
    let both = AddHook {
        address: Some(SecretText::new(ADDRESS.to_owned())),
        ..program(&[outside])
    };
    assert!(fixture.refusal(both).await.contains("takes no address"));
    let added = fixture
        .hooks
        .add(program(&[outside, "--now"]))
        .await
        .unwrap();
    assert_eq!(added.signing_key, None);
    assert_eq!(
        added.hooks[0].command.as_ref().unwrap(),
        &[outside, "--now"]
    );
    assert!(fixture.key_names().await.is_empty());
}

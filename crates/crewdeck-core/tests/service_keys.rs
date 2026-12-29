#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewdeck_core::{
    MemorySecretStore, SERVICE_KEY_MAX_CHARS, SERVICE_KEY_NAME_MAX_CHARS, SecretError, SecretStore,
    ServiceKeyError, ServiceKeys,
};
use crewdeck_store::Store;
use crewdeck_types::{
    AddServiceKey, KeyLink, KeyRefusal, KeySource, ReplaceServiceKey, SecretText, ServiceKey,
    ServiceKeyId,
};
use tempfile::TempDir;

const VALUE: &str = "pat-3f9c1e-top-secret";
const NO_SERVICE: &str = "no secret service on this session";

#[derive(Default)]
struct KeyStore {
    values: MemorySecretStore,
    broken: AtomicBool,
}

impl KeyStore {
    fn works(&self) -> Result<(), SecretError> {
        if self.broken.load(Ordering::SeqCst) {
            Err(SecretError(NO_SERVICE.to_owned()))
        } else {
            Ok(())
        }
    }

    fn set_broken(&self, broken: bool) {
        self.broken.store(broken, Ordering::SeqCst);
    }

    fn holds(&self, id: ServiceKeyId) -> bool {
        self.values
            .read(&format!("service-key-{id}"))
            .unwrap()
            .is_some()
    }
}

impl SecretStore for KeyStore {
    fn save(&self, entry: &str, value: &SecretText) -> Result<(), SecretError> {
        self.works()?;
        self.values.save(entry, value)
    }

    fn read(&self, entry: &str) -> Result<Option<SecretText>, SecretError> {
        self.works()?;
        self.values.read(entry)
    }

    fn delete(&self, entry: &str) -> Result<(), SecretError> {
        self.works()?;
        self.values.delete(entry)
    }
}

struct Fixture {
    dir: TempDir,
    store: Arc<Store>,
    system: Arc<KeyStore>,
    keys: ServiceKeys,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path());
        let system = Arc::new(KeyStore::default());
        let keys = keys(&store, &system);
        Self {
            dir,
            store,
            system,
            keys,
        }
    }

    async fn added(&self, name: &str) -> ServiceKey {
        self.keys.add(request(name, VALUE)).await.unwrap();
        self.listed(name).await
    }

    async fn listed(&self, name: &str) -> ServiceKey {
        self.keys
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|key| key.name == name)
            .unwrap()
    }

    async fn value(&self, id: ServiceKeyId) -> String {
        self.keys.value(id).await.unwrap().reveal().to_owned()
    }

    fn saved_rows(&self) -> usize {
        self.store.reader().unwrap().service_keys().unwrap().len()
    }
}

fn open(dir: &Path) -> Arc<Store> {
    Arc::new(Store::open(dir.join("crewdeck.db")).unwrap())
}

fn keys(store: &Arc<Store>, system: &Arc<KeyStore>) -> ServiceKeys {
    let secrets: Arc<dyn SecretStore> = Arc::<KeyStore>::clone(system);
    ServiceKeys::new(Arc::clone(store), secrets)
}

fn secret(value: &str) -> SecretText {
    SecretText::new(value.to_owned())
}

fn request(name: &str, value: &str) -> AddServiceKey {
    AddServiceKey {
        service: "Azure DevOps".to_owned(),
        name: name.to_owned(),
        value: secret(value),
    }
}

fn replacement(service_key_id: ServiceKeyId, value: &str) -> ReplaceServiceKey {
    ReplaceServiceKey {
        service_key_id,
        value: secret(value),
    }
}

#[tokio::test]
async fn a_saved_key_is_listed_without_its_value_and_still_works_after_a_restart() {
    let fixture = Fixture::new();
    fixture
        .keys
        .add(AddServiceKey {
            service: " Azure   DevOps ".to_owned(),
            name: "Outreach\n".to_owned(),
            value: secret(&format!("  {VALUE}\n")),
        })
        .await
        .unwrap();
    let key = fixture.listed("Outreach").await;
    assert_eq!(key.service, "Azure DevOps");
    assert_eq!(key.only_in_memory, None);
    assert_eq!(key.created_at_ms, key.updated_at_ms);
    assert!(!format!("{key:?}").contains(VALUE));
    fixture.store.close().await;

    let restarted = keys(&open(fixture.dir.path()), &fixture.system);
    assert_eq!(restarted.list().await.unwrap(), std::slice::from_ref(&key));
    assert_eq!(restarted.value(key.id).await.unwrap(), secret(VALUE));
}

#[tokio::test]
async fn a_value_never_reaches_the_data_folder() {
    let fixture = Fixture::new();
    fixture.added("saved").await;
    fixture.system.set_broken(true);
    fixture.added("only in memory").await;
    fixture.store.close().await;
    for file in std::fs::read_dir(fixture.dir.path()).unwrap() {
        let path = file.unwrap().path();
        let content = std::fs::read(&path).unwrap();
        assert!(
            !content
                .windows(VALUE.len())
                .any(|window| window == VALUE.as_bytes()),
            "{}",
            path.display()
        );
    }
}

#[tokio::test]
async fn without_a_key_store_a_key_lives_until_a_restart_and_says_why() {
    let fixture = Fixture::new();
    fixture.system.set_broken(true);
    let key = fixture.added("Outreach").await;
    assert_eq!(key.only_in_memory.as_deref(), Some(NO_SERVICE));
    assert_eq!(fixture.value(key.id).await, VALUE);
    assert_eq!(fixture.saved_rows(), 0);

    let restarted = keys(&fixture.store, &fixture.system);
    assert!(restarted.list().await.unwrap().is_empty());
}

struct SlowKeyStore {
    asked: Mutex<Sender<()>>,
    answer: Mutex<Receiver<()>>,
}

impl SecretStore for SlowKeyStore {
    fn save(&self, _entry: &str, _value: &SecretText) -> Result<(), SecretError> {
        self.asked.lock().unwrap().send(()).unwrap();
        self.answer.lock().unwrap().recv().unwrap();
        Ok(())
    }

    fn read(&self, _entry: &str) -> Result<Option<SecretText>, SecretError> {
        Ok(None)
    }

    fn delete(&self, _entry: &str) -> Result<(), SecretError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_key_is_listed_only_after_the_key_store_has_answered() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path());
    let (asked, was_asked) = channel();
    let (answer, answered) = channel();
    let keys = Arc::new(ServiceKeys::new(
        Arc::clone(&store),
        Arc::new(SlowKeyStore {
            asked: Mutex::new(asked),
            answer: Mutex::new(answered),
        }),
    ));
    let adding = Arc::clone(&keys);
    let added = tokio::spawn(async move { adding.add(request("Outreach", VALUE)).await });
    tokio::task::spawn_blocking(move || was_asked.recv().unwrap())
        .await
        .unwrap();
    assert_eq!(store.reader().unwrap().service_keys().unwrap().len(), 1);
    assert!(keys.list().await.unwrap().is_empty());
    answer.send(()).unwrap();
    added.await.unwrap().unwrap();
    assert_eq!(keys.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_key_in_memory_can_be_replaced_and_deleted() {
    let fixture = Fixture::new();
    fixture.system.set_broken(true);
    let key = fixture.added("Outreach").await;
    fixture
        .keys
        .replace(replacement(key.id, "second"))
        .await
        .unwrap();
    assert_eq!(fixture.value(key.id).await, "second");
    let replaced = fixture.listed("Outreach").await;
    assert_eq!(replaced.id, key.id);
    assert_eq!(replaced.created_at_ms, key.created_at_ms);
    fixture.keys.delete(key.id).await.unwrap();
    assert!(fixture.keys.list().await.unwrap().is_empty());
    assert!(fixture.keys.value(key.id).await.is_err());
}

#[tokio::test]
async fn a_key_in_memory_moves_to_the_key_store_when_it_is_replaced_and_the_store_works() {
    let fixture = Fixture::new();
    fixture.system.set_broken(true);
    let key = fixture.added("Outreach").await;
    fixture.system.set_broken(false);
    tokio::time::sleep(Duration::from_millis(20)).await;
    fixture
        .keys
        .replace(replacement(key.id, "second"))
        .await
        .unwrap();
    let moved = fixture.listed("Outreach").await;
    assert!(moved.updated_at_ms > key.updated_at_ms);
    assert_eq!(moved.created_at_ms, key.created_at_ms);
    assert_eq!((moved.id, moved.only_in_memory), (key.id, None));
    assert_eq!(fixture.keys.list().await.unwrap().len(), 1);
    let restarted = keys(&fixture.store, &fixture.system);
    assert_eq!(restarted.value(key.id).await.unwrap(), secret("second"));
}

#[tokio::test]
async fn replacing_a_saved_key_changes_only_its_value_and_date() {
    let fixture = Fixture::new();
    let key = fixture.added("Outreach").await;
    fixture
        .keys
        .replace(replacement(key.id, "second"))
        .await
        .unwrap();
    assert_eq!(fixture.value(key.id).await, "second");
    let replaced = fixture.listed("Outreach").await;
    assert!(replaced.updated_at_ms >= key.updated_at_ms);
    assert_eq!(
        ServiceKey {
            updated_at_ms: key.updated_at_ms,
            ..replaced
        },
        key
    );
}

#[tokio::test]
async fn a_saved_key_that_cannot_be_replaced_or_deleted_stays_and_says_why() {
    let fixture = Fixture::new();
    let key = fixture.added("Outreach").await;
    fixture.system.set_broken(true);
    let replaced = fixture.keys.replace(replacement(key.id, "second")).await;
    assert!(matches!(replaced, Err(ServiceKeyError::NotReplaced(_))));
    let deleted = fixture.keys.delete(key.id).await.unwrap_err();
    assert!(matches!(deleted, ServiceKeyError::NotDeleted(_)));
    assert!(deleted.to_string().contains(NO_SERVICE), "{deleted}");
    assert!(matches!(
        fixture.keys.value(key.id).await,
        Err(ServiceKeyError::NotRead(_))
    ));
    assert_eq!(
        fixture.keys.list().await.unwrap(),
        std::slice::from_ref(&key)
    );
    fixture.system.set_broken(false);
    assert_eq!(fixture.value(key.id).await, VALUE);
}

#[tokio::test]
async fn deleting_a_saved_key_removes_its_value_and_its_row() {
    let fixture = Fixture::new();
    let key = fixture.added("Outreach").await;
    assert!(fixture.system.holds(key.id));
    fixture.keys.delete(key.id).await.unwrap();
    assert!(!fixture.system.holds(key.id));
    assert_eq!(fixture.saved_rows(), 0);
    assert!(fixture.keys.delete(key.id).await.is_err());
}

#[tokio::test]
async fn a_name_is_used_once_for_each_service() {
    let fixture = Fixture::new();
    fixture.added("Outreach").await;
    fixture.system.set_broken(true);
    fixture.added("Personal").await;
    for taken in ["outreach", "PERSONAL"] {
        let refused = fixture.keys.add(request(taken, "other")).await;
        assert!(
            matches!(refused, Err(ServiceKeyError::AlreadySaved { .. })),
            "{refused:?}"
        );
    }
    fixture
        .keys
        .add(AddServiceKey {
            service: "Jira".to_owned(),
            ..request("Outreach", "other")
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_key_that_cannot_be_right_is_refused_without_repeating_it() {
    let fixture = Fixture::new();
    let long_name = "n".repeat(SERVICE_KEY_NAME_MAX_CHARS + 1);
    let long_value = "k".repeat(SERVICE_KEY_MAX_CHARS + 1);
    let two_lines = format!("{VALUE}\n{VALUE}");
    for (name, value, reason) in [
        (" ", VALUE, "write the name first"),
        ("Outreach", " \n", "write the key first"),
        (long_name.as_str(), VALUE, "at most 100 characters"),
        ("Outreach", long_value.as_str(), "at most 1280 characters"),
        ("Outreach", two_lines.as_str(), "one line"),
    ] {
        let refused = fixture
            .keys
            .add(request(name, value))
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains(reason), "{refused}");
        assert!(!refused.contains(VALUE), "{refused}");
    }
    let nameless = AddServiceKey {
        service: String::new(),
        ..request("Outreach", VALUE)
    };
    assert_eq!(
        fixture.keys.add(nameless).await.unwrap_err().to_string(),
        "write the service first"
    );
    assert!(fixture.keys.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_value_that_was_removed_outside_crewdeck_is_reported_by_name() {
    let fixture = Fixture::new();
    let key = fixture.added("Outreach").await;
    fixture
        .system
        .delete(&format!("service-key-{}", key.id))
        .unwrap();
    let missing = fixture.keys.value(key.id).await.unwrap_err();
    assert!(
        missing.to_string().contains("Azure DevOps Outreach"),
        "{missing}"
    );
    fixture.keys.delete(key.id).await.unwrap();
    assert!(fixture.keys.list().await.unwrap().is_empty());
}

fn link(service: &str, name: &str) -> KeyLink {
    KeyLink {
        service: service.to_owned(),
        name: name.to_owned(),
    }
}

#[tokio::test]
async fn a_key_is_found_by_its_service_and_name_and_not_by_its_id() {
    let fixture = Fixture::new();
    let old = fixture.added("Outreach").await;
    fixture.keys.add(request("home", "other")).await.unwrap();
    let source: &dyn KeySource = &fixture.keys;
    let wanted = link(" azure  devops", "OUTREACH");
    assert_eq!(source.key(&wanted).await, Ok(secret(VALUE)));

    fixture.keys.delete(old.id).await.unwrap();
    assert_eq!(
        source.key(&wanted).await,
        Err(KeyRefusal::Missing(wanted.clone()))
    );
    fixture
        .keys
        .add(request("Outreach", "second"))
        .await
        .unwrap();
    assert_eq!(source.key(&wanted).await, Ok(secret("second")));
}

#[tokio::test]
async fn a_key_that_is_only_in_memory_can_be_asked_for() {
    let fixture = Fixture::new();
    fixture.system.set_broken(true);
    fixture.added("Outreach").await;
    let found = fixture.keys.key(&link("Azure DevOps", "Outreach")).await;
    assert_eq!(found, Ok(secret(VALUE)));
}

#[tokio::test]
async fn a_missing_value_and_a_key_store_that_does_not_answer_are_told_apart() {
    let fixture = Fixture::new();
    let key = fixture.added("Outreach").await;
    let wanted = link("Azure DevOps", "Outreach");
    fixture.system.set_broken(true);
    let refusal = fixture.keys.key(&wanted).await.unwrap_err();
    assert_eq!(
        refusal.to_string(),
        format!(
            "the key Outreach for Azure DevOps could not be read: this computer's key store could not be read: {NO_SERVICE}"
        )
    );

    fixture.system.set_broken(false);
    fixture
        .system
        .delete(&format!("service-key-{}", key.id))
        .unwrap();
    let refusal = fixture.keys.key(&wanted).await.unwrap_err();
    assert_eq!(
        refusal.to_string(),
        "the key Outreach for Azure DevOps is missing from this computer's key store; replace it in Settings > Service keys, or delete it and add it again with crewdeck-cli service-key"
    );

    fixture.keys.delete(key.id).await.unwrap();
    let refusal = fixture.keys.key(&wanted).await.unwrap_err();
    assert_eq!(
        refusal.to_string(),
        "the key Outreach for Azure DevOps is missing; add it again in Settings > Service keys or with crewdeck-cli service-key add"
    );
    fixture.added("Outreach").await;
    assert_eq!(fixture.keys.key(&wanted).await, Ok(secret(VALUE)));
}

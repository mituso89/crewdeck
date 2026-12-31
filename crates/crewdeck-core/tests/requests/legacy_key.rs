use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use crewdeck_core::{Core, LEGACY_ANTHROPIC_KEY, MemorySecretStore, SecretError, SecretStore};
use crewdeck_types::{
    AppSwitch, CoreAnswer, CoreCommand, KeyState, SecretText, SetAppSwitch, SettingsView,
};

use super::CountingHost;
use super::core::open_core_with_secrets;

const ENOUGH_FOR_ONE_WAIT: Duration = Duration::from_secs(10);
const SETTINGS_AT_ONCE: usize = 8;

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }

    fn wait(&self) {
        let open = self.open.lock().unwrap();
        drop(self.opened.wait_while(open, |open| !*open).unwrap());
    }
}

struct LockedSecretStore {
    inner: MemorySecretStore,
    reads: AtomicUsize,
    read_gate: Gate,
    delete_gate: Gate,
}

impl LockedSecretStore {
    fn with_a_saved_key() -> Arc<Self> {
        let inner = MemorySecretStore::default();
        inner
            .save(LEGACY_ANTHROPIC_KEY, &SecretText::new("old-key".to_owned()))
            .unwrap();
        Arc::new(Self {
            inner,
            reads: AtomicUsize::new(0),
            read_gate: Gate::default(),
            delete_gate: Gate::default(),
        })
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl SecretStore for LockedSecretStore {
    fn save(&self, entry: &str, value: &SecretText) -> Result<(), SecretError> {
        self.inner.save(entry, value)
    }

    fn read(&self, entry: &str) -> Result<Option<SecretText>, SecretError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let value = self.inner.read(entry);
        self.read_gate.wait();
        value
    }

    fn delete(&self, entry: &str) -> Result<(), SecretError> {
        self.delete_gate.wait();
        self.inner.delete(entry)
    }
}

fn keep_awake() -> CoreCommand {
    CoreCommand::SetAppSwitch(SetAppSwitch {
        switch: AppSwitch::StayAwake,
        on: true,
    })
}

async fn settings_after(core: &Core, command: CoreCommand) -> SettingsView {
    let answer = tokio::time::timeout(ENOUGH_FOR_ONE_WAIT, core.answer(command))
        .await
        .unwrap()
        .unwrap();
    let CoreAnswer::Settings(settings) = answer else {
        panic!("the answer is not the settings");
    };
    settings
}

async fn until_only_these_hold(secrets: &Arc<LockedSecretStore>, holders: usize) {
    tokio::time::timeout(ENOUGH_FOR_ONE_WAIT, async {
        while Arc::strong_count(secrets) > holders {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn settings_changes_are_answered_while_the_key_store_waits_and_show_the_key_later() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = LockedSecretStore::with_a_saved_key();
    let core = open_core_with_secrets(
        dir.path(),
        Arc::<CountingHost>::default(),
        Arc::<LockedSecretStore>::clone(&secrets),
    );

    let sent: Vec<_> = (0..SETTINGS_AT_ONCE)
        .map(|_| {
            let core = Arc::clone(&core);
            tokio::spawn(async move { settings_after(&core, keep_awake()).await })
        })
        .collect();
    for answer in sent {
        let settings = answer.await.unwrap();
        assert!(settings.stay_awake);
        assert_eq!(settings.anthropic_key, None);
    }
    settings_after(&core, CoreCommand::Settings).await;
    assert_eq!(secrets.reads(), 1);

    secrets.read_gate.open();
    let settings = settings_after(&core, CoreCommand::Settings).await;
    assert_eq!(settings.anthropic_key, Some(KeyState::Saved));
    assert_eq!(secrets.reads(), 1);
    core.store.close().await;
}

#[tokio::test]
async fn a_removed_key_stays_removed_when_an_older_read_ends_later() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = LockedSecretStore::with_a_saved_key();
    let core = open_core_with_secrets(
        dir.path(),
        Arc::<CountingHost>::default(),
        Arc::<LockedSecretStore>::clone(&secrets),
    );
    let holders = Arc::strong_count(&secrets);
    settings_after(&core, CoreCommand::Settings).await;
    assert_eq!(secrets.reads(), 1);

    secrets.delete_gate.open();
    let removed = settings_after(&core, CoreCommand::RemoveAnthropicKey).await;
    assert_eq!(removed.anthropic_key, None);

    secrets.read_gate.open();
    until_only_these_hold(&secrets, holders).await;
    let settings = settings_after(&core, CoreCommand::Settings).await;
    assert_eq!(settings.anthropic_key, None);
    assert_eq!(secrets.reads(), 1);
    core.store.close().await;
}

#[tokio::test]
async fn a_removal_that_waits_for_the_user_does_not_hold_up_the_settings() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = LockedSecretStore::with_a_saved_key();
    secrets.read_gate.open();
    let core = open_core_with_secrets(
        dir.path(),
        Arc::<CountingHost>::default(),
        Arc::<LockedSecretStore>::clone(&secrets),
    );
    let mut removal = Box::pin(core.answer(CoreCommand::RemoveAnthropicKey));
    tokio::select! {
        biased;
        _ = &mut removal => panic!("the removal did not wait"),
        settings = settings_after(&core, CoreCommand::Settings) => {
            assert_eq!(settings.anthropic_key, Some(KeyState::Saved));
        }
    }

    secrets.delete_gate.open();
    let CoreAnswer::Settings(settings) = removal.await.unwrap() else {
        panic!("the answer is not the settings");
    };
    assert_eq!(settings.anthropic_key, None);
    core.store.close().await;
}

#[test]
fn a_key_store_that_never_answers_does_not_keep_the_runtime_from_stopping() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = LockedSecretStore::with_a_saved_key();
    let core = open_core_with_secrets(
        dir.path(),
        Arc::<CountingHost>::default(),
        Arc::<LockedSecretStore>::clone(&secrets),
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::select! {
            biased;
            _ = core.answer(CoreCommand::RemoveAnthropicKey) => panic!("the removal did not wait"),
            _ = settings_after(&core, CoreCommand::Settings) => {}
        }
        core.store.close().await;
    });
    assert_eq!(secrets.reads(), 1);

    let (stopped, has_stopped) = mpsc::channel();
    let stopping = std::thread::spawn(move || {
        drop(runtime);
        stopped.send(()).unwrap();
    });
    let in_time = has_stopped.recv_timeout(ENOUGH_FOR_ONE_WAIT);
    secrets.read_gate.open();
    secrets.delete_gate.open();
    stopping.join().unwrap();
    in_time.unwrap();
}

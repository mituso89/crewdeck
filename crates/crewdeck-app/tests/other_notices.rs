#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewdeck_app::{AppState, Notice, NoticeError, NoticeService, Notices, OtherCardWatch};
use crewdeck_core::{Computers, MemorySecretStore, RemoteAccess, SshSetup};
use crewdeck_store::{PullRequestCardDetails, Store};
use crewdeck_types::{
    AddComputer, AddedComputer, Card, CardShape, Conversation, DecisionOption, PullRequestNeed,
    TaskId,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::task::JoinHandle;

const FAR_CLI: &str = r#"echo '{"crewdeckLink":7,"version":"0.7.0"}'
while read -r line; do
  id=${line#*:}; id=${id%%,*}
  case "$line" in
    *'"kind":"copy"'*) answer=copy ;;
    *'"kind":"about"'*) answer=about ;;
    *'"kind":"snapshot"'*) answer=snapshot ;;
    *'"kind":"conversation"'*) answer=conversation ;;
    *) answer=changed
       while now=$(cat "$HOME/mark"); do
         case "$line" in *"\"after\":\"$now\""*) sleep 0.05 ;; *) break ;; esac
       done
       printf '{"kind":"changed","mark":"%s"}' "$now" > "$HOME/changed" ;;
  esac
  printf '{"id":%s,"result":%s}\n' "$id" "$(cat "$HOME/$answer")"
done"#;

#[derive(Default)]
struct RecordingService(Mutex<Vec<String>>);

impl NoticeService for RecordingService {
    fn check(&self) -> Option<Result<(), NoticeError>> {
        None
    }

    fn show(&self, notice: &Notice) -> Result<(), NoticeError> {
        self.0.lock().unwrap().push(notice.title.clone());
        Ok(())
    }
}

struct Far {
    home: std::path::PathBuf,
    store: Store,
    task: TaskId,
}

fn script(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn question() -> CardShape {
    CardShape::Decision {
        options: vec![DecisionOption {
            id: "yes".to_owned(),
            label: "Yes".to_owned(),
            recommended: false,
        }],
        answer: None,
        expired_at_ms: None,
    }
}

fn pull_request(need: Option<PullRequestNeed>) -> PullRequestCardDetails {
    PullRequestCardDetails {
        url: "https://example.test/pr/1".to_owned(),
        head: "head".to_owned(),
        base: "main".to_owned(),
        base_head: None,
        checks: Vec::new(),
        task_head: "head".to_owned(),
        ended: None,
        need,
    }
}

impl Far {
    async fn new(home: std::path::PathBuf) -> Self {
        script(
            &home.join("Applications/crewdeck.app/Contents/MacOS/crewdeck-cli"),
            FAR_CLI,
        );
        let store = Store::open(home.join("crewdeck.db")).unwrap();
        let writer = store.writer();
        let project = writer
            .create_project("harbor", "/repos/harbor")
            .await
            .unwrap();
        let task = writer.create_task(project.id, "work", "").await.unwrap().id;
        let far = Self { home, store, task };
        far.write(
            "about",
            &json!({"kind":"about","about":{
                "version":"0.7.0","agents":[],"freeDiskBytes":null,"missing":[]
            }}),
        );
        let empty = Conversation {
            messages: Vec::new(),
            cards: Vec::new(),
        };
        far.write("copy", &json!({"kind":"copy","answer":{"kind":"noted"}}));
        far.write("conversation", &done("conversation", &json!(empty)));
        far.publish();
        far
    }

    fn write(&self, name: &str, value: &Value) {
        let new = self.home.join(format!("{name}.new"));
        fs::write(&new, value.to_string()).unwrap();
        fs::rename(new, self.home.join(name)).unwrap();
    }

    fn publish(&self) -> i64 {
        let snapshot = self.store.reader().unwrap().snapshot().unwrap();
        self.write("snapshot", &done("snapshot", &json!(snapshot)));
        self.write("mark", &json!(snapshot.last_seq));
        snapshot.last_seq
    }

    async fn ask(&self, title: &str) -> Card {
        self.store
            .writer()
            .emit_card(self.task, title, "<p>body</p>", question())
            .await
            .unwrap()
    }

    async fn post_pull_request(&self, title: &str, need: Option<PullRequestNeed>) -> Card {
        let details = pull_request(need);
        self.store
            .writer()
            .emit_pull_request_merge_card(self.task, title, "body", question(), details, None)
            .await
            .unwrap()
    }

    async fn replace(&self, old: &Card, title: &str, need: Option<PullRequestNeed>) -> Card {
        self.store
            .writer()
            .replace_open_pull_request_merge_card(
                old.id,
                title,
                "body",
                question(),
                pull_request(need),
                "refreshed",
            )
            .await
            .unwrap()
            .unwrap()
    }
}

fn done(kind: &str, value: &Value) -> Value {
    json!({"kind":"reply","reply":{"kind":"done","answer":{"kind":kind,"value":value}}})
}

struct Here {
    store: Arc<Store>,
    computers: Arc<Computers>,
    watching: JoinHandle<()>,
}

struct Fixture {
    dir: TempDir,
    far: Far,
    service: Arc<RecordingService>,
    front: Arc<AtomicBool>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        script(
            &dir.path().join("ssh"),
            &format!(
                "[ \"$3\" = -G ] && exit 1\nfor last; do :; done\nHOME='{}' PATH=/usr/bin:/bin exec sh -c \"$last\"",
                home.display()
            ),
        );
        Self {
            far: Far::new(home).await,
            dir,
            service: Arc::default(),
            front: Arc::default(),
        }
    }

    fn open(&self) -> Here {
        let here = self.dir.path().join("here");
        fs::create_dir_all(&here).unwrap();
        let state = AppState::open_with_parts(
            &here.join("crewdeck.db"),
            Arc::new(MemorySecretStore::default()),
            HashMap::new(),
            here.clone(),
        );
        let core = state.unwrap().core;
        let store = Arc::clone(&core.store);
        let setup = SshSetup {
            program: self.dir.path().join("ssh"),
            user_config: None,
            system_config: None,
            folder: self.dir.path().join("computers"),
            remote_access: RemoteAccess::only_from(self.dir.path().join("policy.json")),
        };
        let computers = Arc::new(Computers::new(&core, setup));
        let service: Arc<dyn NoticeService> = Arc::<RecordingService>::clone(&self.service);
        let watch = OtherCardWatch::new(
            Arc::clone(&computers),
            Arc::clone(&store),
            Arc::new(Notices::new(service)),
        );
        let front = Arc::clone(&self.front);
        Here {
            store,
            computers,
            watching: tokio::spawn(watch.run(move || front.load(Ordering::SeqCst))),
        }
    }

    async fn added(&self) -> Here {
        let here = self.open();
        let input = AddComputer {
            address: "mac-mini".to_owned(),
        };
        let added = here.computers.add(&input).await.unwrap();
        assert!(matches!(added, AddedComputer::Added { .. }), "{added:?}");
        self.show(&here).await;
        here
    }

    async fn started(&self) -> Here {
        let here = self.open();
        here.computers.start().await.unwrap();
        here
    }

    async fn show(&self, here: &Here) {
        let seq = self.far.publish();
        wait_until(|| {
            let others = here.computers.others();
            others
                .iter()
                .any(|other| other.reachable && other.snapshot.last_seq == seq)
        })
        .await;
    }

    async fn shown(&self, expected: &[&str]) {
        wait_until(|| self.service.0.lock().unwrap().len() >= expected.len()).await;
        assert_eq!(*self.service.0.lock().unwrap(), expected);
    }
}

impl Here {
    async fn crash(self) {
        self.watching.abort();
        assert!(self.watching.await.unwrap_err().is_cancelled());
        assert_eq!(Arc::strong_count(&self.computers), 1);
        drop(self.computers);
    }

    async fn quit(self) {
        self.computers.stop().await;
        self.crash().await;
    }

    fn noticed(&self, card: &Card) -> bool {
        let saved = self.store.reader().unwrap().last_views().unwrap();
        saved.iter().any(|saved| {
            let noticed = saved.noticed.iter().flatten();
            noticed.into_iter().any(|known| known.mark == card.id)
        })
    }
}

async fn wait_until(ready: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("waited too long"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_card_notifies_once_when_it_starts_to_need_an_answer() {
    let fixture = Fixture::new().await;
    fixture.far.ask("Open before it was added?").await;
    fixture.far.publish();
    let here = fixture.added().await;
    let waiting = fixture.far.post_pull_request("Waits", None).await;
    fixture.show(&here).await;
    let need = Some(PullRequestNeed::Merge);
    let offered = fixture.far.replace(&waiting, "Merge?", need).await;
    fixture.show(&here).await;
    fixture.shown(&["HA-1 on mac-mini: Merge?"]).await;

    let again = fixture.far.replace(&offered, "Merge again?", need).await;
    fixture.show(&here).await;
    let waits = fixture.far.replace(&again, "Waits again", None).await;
    fixture.show(&here).await;
    let back = fixture.far.replace(&waits, "Merge now?", need).await;
    fixture.show(&here).await;
    let need = Some(PullRequestNeed::FailedCheck);
    fixture.far.replace(&back, "Check failed", need).await;
    fixture.show(&here).await;
    fixture
        .shown(&["HA-1 on mac-mini: Merge?", "HA-1 on mac-mini: Check failed"])
        .await;
    here.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_the_other_computer_already_noticed_still_notifies_here() {
    let fixture = Fixture::new().await;
    let here = fixture.added().await;
    fixture.far.ask("Which database?").await;
    let taken = fixture.far.store.writer().take_unnoticed_cards().await;
    assert_eq!(taken.unwrap().len(), 1);
    fixture.show(&here).await;
    fixture.shown(&["HA-1 on mac-mini: Which database?"]).await;
    here.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cards_opened_while_crewdeck_was_closed_notify_once_even_after_a_crash() {
    let fixture = Fixture::new().await;
    fixture.added().await.quit().await;
    fixture.far.ask("First at night?").await;
    fixture.far.ask("Second at night?").await;
    fixture.far.publish();

    let here = fixture.started().await;
    let night = [
        "HA-1 on mac-mini: First at night?",
        "HA-1 on mac-mini: Second at night?",
    ];
    fixture.shown(&night).await;
    here.crash().await;

    let here = fixture.started().await;
    fixture.show(&here).await;
    fixture.far.ask("In the morning?").await;
    fixture.show(&here).await;
    fixture
        .shown(&[night[0], night[1], "HA-1 on mac-mini: In the morning?"])
        .await;
    here.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_seen_in_front_is_noticed_and_forgotten_when_it_is_answered() {
    let fixture = Fixture::new().await;
    let here = fixture.added().await;
    fixture.front.store(true, Ordering::SeqCst);
    let seen = fixture.far.ask("Seen in the window?").await;
    fixture.show(&here).await;
    wait_until(|| here.noticed(&seen)).await;
    here.crash().await;

    fixture.front.store(false, Ordering::SeqCst);
    let here = fixture.started().await;
    fixture.show(&here).await;
    let writer = fixture.far.store.writer();
    writer.answer_decision(seen.id, "yes", None).await.unwrap();
    let new = fixture.far.ask("New?").await;
    fixture.show(&here).await;
    fixture.shown(&["HA-1 on mac-mini: New?"]).await;
    assert!(here.noticed(&new));
    assert!(!here.noticed(&seen));
    here.quit().await;
}

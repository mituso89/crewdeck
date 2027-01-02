#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewdeck_core::{AwakeKeeper, AwakeSystem, Power, watch_work};
use crewdeck_store::{NewAgentSession, Store};
use crewdeck_types::{
    AgentKind, AgentSessionId, InboxRecipient, ManualClock, SessionRole, WorkerLocation,
};

const CHECK: Duration = Duration::from_millis(5);
const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Held,
    Released,
    Refused,
}

struct FakeSystem {
    power: Arc<Mutex<Power>>,
    refuse: Arc<AtomicBool>,
    seen: Sender<Seen>,
}

struct FakeHold(Sender<Seen>);

impl Drop for FakeHold {
    fn drop(&mut self) {
        let _ = self.0.send(Seen::Released);
    }
}

impl AwakeSystem for FakeSystem {
    type Hold = FakeHold;
    type Error = &'static str;

    fn power(&self) -> Power {
        *self.power.lock().unwrap()
    }

    fn hold(&self) -> Result<FakeHold, &'static str> {
        if self.refuse.load(Ordering::SeqCst) {
            let _ = self.seen.send(Seen::Refused);
            return Err("refused");
        }
        let _ = self.seen.send(Seen::Held);
        Ok(FakeHold(self.seen.clone()))
    }
}

struct Fixture {
    keeper: AwakeKeeper,
    power: Arc<Mutex<Power>>,
    refuse: Arc<AtomicBool>,
    seen: Receiver<Seen>,
}

fn fixture() -> Fixture {
    let (sender, seen) = channel();
    let power = Arc::new(Mutex::new(Power::External));
    let refuse = Arc::new(AtomicBool::new(false));
    let system = FakeSystem {
        power: Arc::clone(&power),
        refuse: Arc::clone(&refuse),
        seen: sender,
    };
    Fixture {
        keeper: AwakeKeeper::start_with_check(system, CHECK).unwrap(),
        power,
        refuse,
        seen,
    }
}

impl Fixture {
    fn next(&self) -> Seen {
        self.seen.recv_timeout(PATIENCE).unwrap()
    }

    fn set_power(&self, power: Power) {
        *self.power.lock().unwrap() = power;
    }
}

#[test]
fn the_hold_follows_the_work() {
    let fixture = fixture();
    fixture.keeper.set_working(true);
    assert_eq!(fixture.next(), Seen::Held);
    fixture.keeper.set_working(false);
    assert_eq!(fixture.next(), Seen::Released);
}

#[test]
fn unplugging_releases_the_hold_and_plugging_in_takes_it_again() {
    let fixture = fixture();
    fixture.keeper.set_working(true);
    assert_eq!(fixture.next(), Seen::Held);
    for power in [Power::Battery, Power::Unknown] {
        fixture.set_power(power);
        assert_eq!(fixture.next(), Seen::Released);
        fixture.set_power(Power::External);
        assert_eq!(fixture.next(), Seen::Held);
    }
}

#[test]
fn stopping_releases_the_hold() {
    let fixture = fixture();
    fixture.keeper.set_working(true);
    assert_eq!(fixture.next(), Seen::Held);
    fixture.keeper.stop();
    assert_eq!(fixture.next(), Seen::Released);
}

#[test]
fn a_refused_hold_is_tried_again_while_work_goes_on() {
    let fixture = fixture();
    fixture.refuse.store(true, Ordering::SeqCst);
    fixture.keeper.set_working(true);
    assert_eq!(fixture.next(), Seen::Refused);
    fixture.refuse.store(false, Ordering::SeqCst);
    while fixture.next() != Seen::Held {}
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_holds_the_computer_until_it_ends_or_the_switch_is_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1_000));
    let path = dir.path().join("crewdeck.db");
    let store = Arc::new(Store::open_with_clock(path, clock).unwrap());
    let fixture = fixture();
    tokio::spawn(watch_work(Arc::clone(&store), fixture.keeper.clone()));

    let writer = store.writer();
    let project = writer
        .create_project("harbor", "/repos/harbor")
        .await
        .unwrap();
    let task = writer.create_task(project.id, "work", "").await.unwrap();
    let session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: WorkerLocation::Local,
            },
            "do the work".to_owned(),
        )
        .await
        .unwrap();
    let message = store
        .reader()
        .unwrap()
        .oldest_unacknowledged_inbox_message(&InboxRecipient::CrewSession {
            session_id: session.id,
        })
        .unwrap()
        .unwrap();
    writer.start_inbox_delivery(message.id).await.unwrap();
    assert_eq!(fixture.next(), Seen::Held);

    for (on, expected) in [(false, Seen::Released), (true, Seen::Held)] {
        writer.set_stay_awake(on).await.unwrap();
        assert_eq!(fixture.next(), expected);
    }
    writer.acknowledge_inbox_message(message.id).await.unwrap();
    assert_eq!(fixture.next(), Seen::Released);
}

#[cfg(any(target_os = "macos", windows))]
mod system {
    use std::process::Command;

    use crewdeck_core::SystemAwake;

    use super::{AwakeSystem, Power};

    #[test]
    fn the_power_state_can_be_read() {
        assert_ne!(SystemAwake.power(), Power::Unknown);
    }

    fn listed_holds() -> String {
        let output = if cfg!(windows) {
            Command::new("powercfg").arg("/requests").output()
        } else {
            Command::new("pmset").args(["-g", "assertions"]).output()
        }
        .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn a_hold_is_listed_by_the_system_until_it_is_dropped() {
        let name = if cfg!(windows) {
            std::env::current_exe()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        } else {
            "A crewdeck crewmate is working".to_owned()
        };
        let hold = SystemAwake.hold().unwrap();
        let during = listed_holds();
        drop(hold);
        let after = listed_holds();
        let may_list = !cfg!(windows) || during.contains("SYSTEM:");
        if may_list {
            assert!(during.contains(&name), "{during}");
            assert!(!after.contains(&name), "{after}");
        }
    }
}

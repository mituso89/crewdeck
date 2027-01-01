use std::sync::{Arc, Mutex, MutexGuard};

use crewdeck_store::Store;
use crewdeck_types::{
    CommandError, Computer, ComputerConnection, ComputerView, CoreAnswer, CoreCommand, CoreReply,
    CoreRequest, DeviceId, LastView, OtherComputer, OtherConversation, RequestId,
};
use tokio::sync::{Notify, watch};

use super::link::Link;
use super::locked;
use super::problem::LinkProblem;
use super::wire::{LinkAsk, LinkRefusal, LinkResult};
use crate::requests::Look;

const SAVE_EVERY_MS: i64 = 30_000;

fn not_known(problem: &str) -> String {
    format!(
        "{problem} crewdeck does not know whether this was done there. Look at what is there before you try again."
    )
}

#[derive(Clone)]
pub(super) struct Signals {
    pub connections: watch::Sender<u64>,
    pub views: watch::Sender<u64>,
}

impl Signals {
    pub fn new() -> Self {
        Self {
            connections: watch::Sender::new(0),
            views: watch::Sender::new(0),
        }
    }

    pub fn tell(times: &watch::Sender<u64>) {
        times.send_modify(|times| *times += 1);
    }
}

#[derive(Clone)]
pub(super) struct Seen {
    pub view: Arc<LastView>,
    pub at_ms: i64,
}

struct Shown {
    connection: ComputerConnection,
    live: Option<Arc<Link>>,
    seen: Option<Seen>,
    saved: Option<Seen>,
}

pub(super) struct Place {
    pub computer: Computer,
    pub wake: Notify,
    pub look_again: Notify,
    store: Arc<Store>,
    signals: Signals,
    shown: Mutex<Shown>,
}

impl Place {
    pub fn new(
        computer: Computer,
        connection: ComputerConnection,
        seen: Option<Seen>,
        store: Arc<Store>,
        signals: Signals,
    ) -> Self {
        Self {
            computer,
            wake: Notify::new(),
            look_again: Notify::new(),
            store,
            signals,
            shown: Mutex::new(Shown {
                connection,
                live: None,
                saved: seen.clone(),
                seen,
            }),
        }
    }

    fn shown(&self) -> MutexGuard<'_, Shown> {
        locked(&self.shown)
    }

    pub fn view(&self) -> ComputerView {
        ComputerView {
            id: self.computer.id,
            name: self.computer.name.clone(),
            address: self.computer.address.clone(),
            connection: self.shown().connection.clone(),
        }
    }

    pub fn other(&self) -> Option<OtherComputer> {
        let shown = self.shown();
        let seen = shown.seen.as_ref()?;
        Some(OtherComputer {
            id: self.computer.id,
            name: self.computer.name.clone(),
            reachable: shown.live.is_some(),
            seen_at_ms: seen.at_ms,
            snapshot: seen.view.snapshot.clone(),
        })
    }

    pub fn conversation(&self) -> Option<OtherConversation> {
        let shown = self.shown();
        Some(OtherConversation {
            computer_id: self.computer.id,
            conversation: shown.seen.as_ref()?.view.conversation.clone(),
        })
    }

    pub fn show(&self, connection: ComputerConnection) {
        let mut shown = self.shown();
        if shown.connection != connection {
            shown.connection = connection;
            drop(shown);
            Signals::tell(&self.signals.connections);
        }
    }

    pub fn lost(&self, connection: ComputerConnection) {
        let was_live = self.shown().live.take().is_some();
        self.show(connection);
        if was_live {
            Signals::tell(&self.signals.views);
        }
    }

    pub fn heard(&self) {
        if let Some(seen) = &mut self.shown().seen {
            seen.at_ms = self.store.clock().now_ms();
        }
    }

    pub fn looked(&self, link: &Arc<Link>, view: LastView) {
        let at_ms = self.store.clock().now_ms();
        {
            let mut shown = self.shown();
            let view = match &shown.seen {
                Some(seen) if *seen.view == view => Arc::clone(&seen.view),
                _ => Arc::new(view),
            };
            shown.seen = Some(Seen { view, at_ms });
            shown.live = Some(Arc::clone(link));
        }
        Signals::tell(&self.signals.views);
    }

    pub fn is_live(&self) -> bool {
        self.shown().live.is_some()
    }

    pub async fn save_when_due(&self) {
        let due = {
            let shown = self.shown();
            match (&shown.seen, &shown.saved) {
                (Some(seen), Some(saved)) => {
                    !Arc::ptr_eq(&seen.view, &saved.view)
                        && seen.at_ms - saved.at_ms >= SAVE_EVERY_MS
                }
                (seen, None) => seen.is_some(),
                (None, Some(_)) => false,
            }
        };
        if due {
            self.save().await;
        }
    }

    pub async fn save(&self) {
        let seen = {
            let shown = self.shown();
            let Some(seen) = &shown.seen else { return };
            if shown.saved.as_ref().is_some_and(|saved| {
                saved.at_ms == seen.at_ms && Arc::ptr_eq(&saved.view, &seen.view)
            }) {
                return;
            }
            seen.clone()
        };
        let writer = self.store.writer();
        let saved = writer
            .save_last_view(self.computer.id, Arc::clone(&seen.view), seen.at_ms)
            .await;
        match saved {
            Ok(()) => self.shown().saved = Some(seen),
            Err(error) => eprintln!(
                "crewdeck: what {} last showed could not be saved: {error}",
                self.computer.name
            ),
        }
    }

    pub async fn request(
        &self,
        device_id: DeviceId,
        command: CoreCommand,
    ) -> Result<CoreAnswer, CommandError> {
        let name = &self.computer.name;
        let address = &self.computer.address;
        let refused = |message: String| CommandError { message };
        let link = self.shown().live.clone().ok_or_else(|| {
            refused(format!(
                "{name} is out of reach, so this cannot be done there now. Nothing was sent."
            ))
        })?;
        let changes_something = Look::after(&command).is_some();
        let request = Box::new(CoreRequest {
            id: RequestId::new(),
            device_id,
            command,
        });
        let asked = link.ask(LinkAsk::Request { request }).await;
        if changes_something {
            self.look_again.notify_one();
        }
        match asked {
            Ok(LinkResult::Reply { reply }) => match *reply {
                CoreReply::Done { answer } | CoreReply::AlreadyDone { now: answer } => Ok(answer),
                CoreReply::Unfinished { .. } => Err(refused(format!(
                    "crewdeck on {name} stopped in the middle of this. Look at what is there before you try again."
                ))),
            },
            Ok(LinkResult::NotDone { error }) => Err(error),
            Ok(LinkResult::Refused { reason, message }) => {
                let problem = LinkProblem::of_refusal(address, reason, &message);
                if changes_something && reason == LinkRefusal::Failed {
                    return Err(refused(not_known(&problem.message)));
                }
                Err(refused(problem.message))
            }
            Ok(LinkResult::About { .. } | LinkResult::Changed { .. }) => {
                Err(refused(LinkProblem::broken(address).message))
            }
            Err(problem) if changes_something && problem.may_have_arrived() => {
                Err(refused(not_known(&problem.message)))
            }
            Err(problem) => Err(refused(problem.message)),
        }
    }
}

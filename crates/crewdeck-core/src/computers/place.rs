use std::sync::{Arc, Mutex, MutexGuard};

use crewdeck_store::Store;
use crewdeck_types::{
    CommandError, Computer, ComputerConnection, ComputerCopy, ComputerView, CoreAnswer,
    CoreCommand, CoreReply, CoreRequest, DeviceId, LastView, NoticedCard, OtherComputer,
    OtherConversation, RequestId,
};
use tokio::sync::{Notify, watch};

use super::copying::KeptCopy;
use super::link::Link;
use super::noticed::{NewCards, is_noticed, needing_notice, noticed_after, waiting_card};
use super::problem::LinkProblem;
use super::wire::{LinkAsk, LinkRefusal, LinkResult};
use super::{Taken, locked};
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
    pub noticed: Option<Vec<NoticedCard>>,
    pub at_ms: i64,
}

impl Seen {
    fn is_same(&self, other: &Self) -> bool {
        self.at_ms == other.at_ms
            && Arc::ptr_eq(&self.view, &other.view)
            && self.noticed == other.noticed
    }

    fn add_noticed(&mut self, new: &[NoticedCard]) {
        let noticed = self.noticed.get_or_insert_default();
        for card in new {
            if !is_noticed(noticed, card) {
                noticed.push(*card);
            }
        }
    }
}

struct Shown {
    connection: ComputerConnection,
    still_runs: Option<String>,
    live: Option<Arc<Link>>,
    seen: Option<Seen>,
    saved: Option<Seen>,
}

pub(super) struct KeptPart {
    pub copy: KeptCopy,
    pub taken: Option<Arc<Taken>>,
    pub not_opened: Option<String>,
}

pub(super) struct Place {
    pub computer: Computer,
    pub wake: Notify,
    pub look_again: Notify,
    pub copy: KeptCopy,
    pub taken: Option<Arc<Taken>>,
    not_opened: Option<String>,
    pub signals: Signals,
    store: Arc<Store>,
    shown: Mutex<Shown>,
    saving: tokio::sync::Mutex<()>,
}

impl Place {
    pub fn new(
        computer: Computer,
        connection: ComputerConnection,
        seen: Option<Seen>,
        kept: KeptPart,
        store: Arc<Store>,
        signals: Signals,
    ) -> Self {
        let KeptPart {
            copy,
            taken,
            not_opened,
        } = kept;
        Self {
            computer,
            copy,
            taken,
            not_opened,
            wake: Notify::new(),
            look_again: Notify::new(),
            store,
            signals,
            shown: Mutex::new(Shown {
                connection,
                still_runs: None,
                live: None,
                saved: seen.clone(),
                seen,
            }),
            saving: tokio::sync::Mutex::default(),
        }
    }

    fn shown(&self) -> MutexGuard<'_, Shown> {
        locked(&self.shown)
    }

    pub fn view(&self) -> ComputerView {
        let (address, copy) = match (&self.taken, &self.not_opened) {
            (Some(taken), _) => (taken.told().address, taken.view()),
            (None, Some(why)) => (
                self.computer.address.clone(),
                ComputerCopy::TakenOver {
                    copied_at_ms: None,
                    projects: Vec::new(),
                    working: false,
                    told: false,
                    not_told_because: None,
                    not_opened_because: Some(why.clone()),
                    there: None,
                },
            ),
            (None, None) => (
                self.computer.address.clone(),
                self.copy.view(self.is_live()),
            ),
        };
        ComputerView {
            id: self.computer.id,
            name: self.computer.name.clone(),
            address,
            connection: self.shown().connection.clone(),
            copy,
        }
    }

    pub fn refuse_not_opened(&self) -> Result<(), CommandError> {
        match &self.not_opened {
            Some(why) => Err(CommandError {
                message: why.clone(),
            }),
            None => Ok(()),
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
        match &connection {
            ComputerConnection::Connecting => {}
            ComputerConnection::Connected { .. } => shown.still_runs = None,
            ComputerConnection::NotConnected { problem, .. } => {
                shown.still_runs = problem.still_runs.then(|| problem.message.clone());
            }
        }
        if shown.connection != connection {
            shown.connection = connection;
            drop(shown);
            Signals::tell(&self.signals.connections);
        }
    }

    pub fn lost(&self, connection: ComputerConnection) {
        let was_live = self.shown().live.take().is_some();
        self.copy_falls_behind();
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

    pub async fn looked(&self, link: &Arc<Link>, view: LastView) {
        let at_ms = self.store.clock().now_ms();
        {
            let mut shown = self.shown();
            let view = match &shown.seen {
                Some(seen) if *seen.view == view => Arc::clone(&seen.view),
                _ => Arc::new(view),
            };
            let earlier = shown.seen.as_ref().and_then(|seen| seen.noticed.as_deref());
            let noticed = Some(noticed_after(earlier, &view.snapshot));
            shown.seen = Some(Seen {
                view,
                noticed,
                at_ms,
            });
            shown.live = Some(Arc::clone(link));
        }
        self.copy.due.notify_one();
        if let Some(taken) = &self.taken {
            self.refresh(taken).await;
        }
        Signals::tell(&self.signals.views);
    }

    pub fn live_link(&self) -> Option<Arc<Link>> {
        self.shown().live.clone()
    }

    pub async fn refresh(&self, taken: &Taken) {
        match taken.refresh().await {
            Ok(true) => Signals::tell(&self.signals.connections),
            Ok(false) => {}
            Err(error) => eprintln!(
                "crewdeck: the taken over work of {} could not be read: {}",
                self.computer.name, error.message
            ),
        }
    }

    pub fn is_live(&self) -> bool {
        self.shown().live.is_some()
    }

    pub fn still_runs(&self) -> Option<String> {
        self.shown().still_runs.clone()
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
        let _saving = self.saving.lock().await;
        let seen = {
            let shown = self.shown();
            let Some(seen) = &shown.seen else { return };
            if shown
                .saved
                .as_ref()
                .is_some_and(|saved| saved.is_same(seen))
            {
                return;
            }
            seen.clone()
        };
        self.write(seen).await;
    }

    async fn write(&self, seen: Seen) -> bool {
        let writer = self.store.writer();
        let saved = writer
            .save_last_view(
                self.computer.id,
                Arc::clone(&seen.view),
                seen.noticed.clone(),
                seen.at_ms,
            )
            .await;
        match saved {
            Ok(()) => {
                self.shown().saved = Some(seen);
                true
            }
            Err(error) => {
                eprintln!(
                    "crewdeck: what {} last showed could not be saved: {error}",
                    self.computer.name
                );
                false
            }
        }
    }

    pub async fn take_new_cards(&self) -> Option<NewCards> {
        let _saving = self.saving.lock().await;
        let mut seen = {
            let shown = self.shown();
            shown.live.as_ref()?;
            shown.seen.clone()?
        };
        let noticed = seen.noticed.as_deref().unwrap_or_default();
        let view = Arc::clone(&seen.view);
        let (cards, new): (Vec<_>, Vec<_>) = needing_notice(&view.snapshot)
            .filter(|(_, card)| !is_noticed(noticed, card))
            .map(|(card, noticed)| (waiting_card(card, &view.snapshot), noticed))
            .unzip();
        if new.is_empty() {
            return None;
        }
        seen.add_noticed(&new);
        if !self.write(seen).await {
            return None;
        }
        if let Some(seen) = &mut self.shown().seen {
            seen.add_noticed(&new);
        }
        Some(NewCards {
            computer: self.computer.name.clone(),
            cards,
        })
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
            Ok(
                LinkResult::About { .. }
                | LinkResult::Changed { .. }
                | LinkResult::Update { .. }
                | LinkResult::Copy { .. },
            ) => Err(refused(LinkProblem::broken(address).message)),
            Err(problem) if changes_something && problem.may_have_arrived() => {
                Err(refused(not_known(&problem.message)))
            }
            Err(problem) => Err(refused(problem.message)),
        }
    }
}

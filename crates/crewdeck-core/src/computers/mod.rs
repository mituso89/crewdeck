mod about;
mod keeper;
mod link;
mod messages;
mod moving;
mod names;
mod network;
mod noticed;
mod place;
mod problem;
mod saved;
mod ssh;
mod updating;
mod wire;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crewdeck_store::Store;
use crewdeck_types::{
    AddComputer, AddedComputer, CommandError, Computer, ComputerConnection, ComputerId,
    ComputerView, CoreAnswer, CoreCommand, DeviceId, MessageSent, MessageTo, OtherComputer,
    OtherConversation, ProjectId, RequestId, UpdateComputer, UpdatedComputer, WaitingMessage,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub(crate) use about::answer_link;
use keeper::{FirstLook, Keeper, ask_about};
use link::Link;
use messages::Messages;
use names::ssh_names;
use network::public_host;
pub use noticed::NewCards;
use place::{Place, Seen, Signals};
use saved::SavedComputers;
pub use ssh::SshSetup;
use ssh::computer_address;
use updating::{UPDATE_WAIT, update_there};
pub use wire::{
    CliInstall, CliPackage, LINK_ANSWER_MAX_BYTES, LINK_REQUEST_MAX_BYTES, LinkAnswer, LinkAsk,
    LinkHello, LinkRefusal, LinkRequest, LinkResult, LinkVersion,
};

const MESSAGE_ANSWER_WAIT: Duration = Duration::from_secs(60);

pub struct Computers {
    setup: SshSetup,
    device_id: DeviceId,
    store: Arc<Store>,
    saved: SavedComputers,
    messages: Arc<Messages>,
    changing: tokio::sync::Mutex<()>,
    kept: Mutex<Vec<Kept>>,
    signals: Signals,
    moving: tokio::sync::Mutex<()>,
}

struct Kept {
    place: Arc<Place>,
    keeping: JoinHandle<()>,
    delivering: JoinHandle<()>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.keeping.abort();
        self.delivering.abort();
    }
}

impl Computers {
    #[must_use]
    pub fn new(store: Arc<Store>, setup: SshSetup, device_id: DeviceId) -> Self {
        Self {
            setup,
            device_id,
            saved: SavedComputers::new(Arc::clone(&store)),
            messages: Arc::new(Messages::new(
                Arc::clone(&store),
                device_id,
                MESSAGE_ANSWER_WAIT,
            )),
            store,
            changing: tokio::sync::Mutex::default(),
            kept: Mutex::default(),
            signals: Signals::new(),
            moving: tokio::sync::Mutex::default(),
        }
    }

    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.signals.connections.subscribe()
    }

    #[must_use]
    pub fn subscribe_views(&self) -> watch::Receiver<u64> {
        self.signals.views.subscribe()
    }

    pub async fn start(&self) -> Result<(), CommandError> {
        let _changing = self.changing.lock().await;
        let mut views = self.saved.last_views().await?;
        let kept: Vec<Kept> = self
            .saved
            .list()
            .await?
            .into_iter()
            .map(|computer| {
                let seen = views.remove(&computer.id);
                self.keep(computer, ComputerConnection::Connecting, seen, None)
            })
            .collect();
        self.kept().extend(kept);
        self.tell();
        Ok(())
    }

    #[must_use]
    pub fn list(&self) -> Vec<ComputerView> {
        self.kept().iter().map(|kept| kept.place.view()).collect()
    }

    #[must_use]
    pub fn others(&self) -> Vec<OtherComputer> {
        self.kept()
            .iter()
            .filter_map(|kept| kept.place.other())
            .collect()
    }

    #[must_use]
    pub fn conversations(&self) -> Vec<OtherConversation> {
        self.kept()
            .iter()
            .filter_map(|kept| kept.place.conversation())
            .collect()
    }

    pub async fn take_new_cards(&self) -> Vec<NewCards> {
        let places: Vec<Arc<Place>> = self
            .kept()
            .iter()
            .map(|kept| Arc::clone(&kept.place))
            .collect();
        let mut found = Vec::new();
        for place in places {
            found.extend(place.take_new_cards().await);
        }
        found
    }

    pub async fn request(
        &self,
        id: ComputerId,
        command: CoreCommand,
    ) -> Result<CoreAnswer, CommandError> {
        let place = self.place(id)?;
        place.request(self.device_id, command).await
    }

    pub fn subscribe_messages(&self) -> watch::Receiver<u64> {
        self.messages.subscribe()
    }

    pub async fn send_message(&self, input: MessageTo) -> Result<MessageSent, CommandError> {
        let place = self.place(input.computer_id)?;
        self.messages.send(&place, input.message).await
    }

    pub async fn waiting_messages(&self) -> Result<Vec<WaitingMessage>, CommandError> {
        self.messages.list().await
    }

    pub async fn cancel_message(
        &self,
        computer_id: ComputerId,
        id: RequestId,
    ) -> Result<Vec<WaitingMessage>, CommandError> {
        let place = self.place(computer_id)?;
        self.messages.cancel(&place, id).await?;
        self.messages.list().await
    }

    pub(crate) async fn messages_for(
        &self,
        computer_id: ComputerId,
        project_id: ProjectId,
    ) -> Result<usize, CommandError> {
        self.messages.count_for(computer_id, project_id).await
    }

    pub(crate) fn address(&self, id: ComputerId) -> Result<String, CommandError> {
        Ok(self.place(id)?.computer.address.clone())
    }

    pub async fn suggestions(&self) -> Result<Vec<String>, CommandError> {
        let Some(config) = self.setup.user_config.clone() else {
            return Ok(Vec::new());
        };
        let names = tokio::task::spawn_blocking(move || ssh_names(&config))
            .await
            .map_err(|error| CommandError {
                message: error.to_string(),
            })?;
        let kept = self.kept();
        Ok(names
            .into_iter()
            .filter(|name| kept.iter().all(|kept| kept.place.computer.address != *name))
            .collect())
    }

    pub async fn add(&self, input: &AddComputer) -> Result<AddedComputer, CommandError> {
        let address =
            computer_address(&input.address).map_err(|message| CommandError { message })?;
        self.refuse_listed(&address)?;
        let first = async {
            let link = Link::open(&self.setup, &address).await?;
            let about = ask_about(&link, &address).await?;
            Ok((link, about))
        };
        let (first, public_host) = tokio::join!(first, public_host(&self.setup, &address));
        let (link, about) = match first {
            Ok(first) => first,
            Err(problem) => {
                let problem: problem::LinkProblem = problem;
                return Ok(AddedComputer::NotAdded {
                    problem: problem.shown(&address),
                    public_host,
                });
            }
        };
        let _changing = self.changing.lock().await;
        self.refuse_listed(&address)?;
        let computer = self.saved.add(&address).await?;
        let connected = ComputerConnection::Connected {
            about,
            public_host: public_host.clone(),
        };
        let first = FirstLook { link, public_host };
        let kept = self.keep(computer, connected, None, Some(first));
        self.kept().push(kept);
        self.tell();
        Ok(AddedComputer::Added {
            computers: self.list(),
        })
    }

    fn refuse_listed(&self, address: &str) -> Result<(), CommandError> {
        if self
            .kept()
            .iter()
            .any(|kept| kept.place.computer.address == address)
        {
            return Err(CommandError {
                message: format!("{address} is already in the list"),
            });
        }
        Ok(())
    }

    pub fn check_again(&self, id: ComputerId) -> Result<Vec<ComputerView>, CommandError> {
        let place = self.place(id)?;
        place.show(ComputerConnection::Connecting);
        place.wake.notify_one();
        Ok(self.list())
    }

    pub async fn update_there(
        &self,
        input: &UpdateComputer,
    ) -> Result<UpdatedComputer, CommandError> {
        let address =
            computer_address(&input.address).map_err(|message| CommandError { message })?;
        let updated = update_there(&self.setup, &address, UPDATE_WAIT).await;
        for kept in self.kept().iter() {
            if kept.place.computer.address == address {
                if !matches!(updated, UpdatedComputer::NotUpdated { .. }) {
                    kept.place.show(ComputerConnection::Connecting);
                }
                kept.place.wake.notify_one();
            }
        }
        Ok(updated)
    }

    pub async fn remove(&self, id: ComputerId) -> Result<Vec<ComputerView>, CommandError> {
        let _changing = self.changing.lock().await;
        self.saved.remove(id).await?;
        self.kept().retain(|kept| kept.place.computer.id != id);
        self.messages.forget(id);
        self.tell();
        Ok(self.list())
    }

    pub async fn stop(&self) {
        let ending: Vec<Kept> = std::mem::take(&mut *self.kept());
        for mut kept in ending {
            kept.keeping.abort();
            kept.delivering.abort();
            let _ = (&mut kept.keeping).await;
            let _ = (&mut kept.delivering).await;
            kept.place.save().await;
        }
    }

    fn keep(
        &self,
        computer: Computer,
        connection: ComputerConnection,
        seen: Option<Seen>,
        first: Option<FirstLook>,
    ) -> Kept {
        let place = Arc::new(Place::new(
            computer,
            connection,
            seen,
            Arc::clone(&self.store),
            self.signals.clone(),
        ));
        let keeper = Keeper {
            setup: self.setup.clone(),
            device_id: self.device_id,
            place: Arc::clone(&place),
        };
        let messages = Arc::clone(&self.messages);
        let delivering =
            messages.deliver_when_in_reach(Arc::clone(&place), self.signals.views.subscribe());
        Kept {
            place,
            keeping: tokio::spawn(keeper.keep_connected(first)),
            delivering: tokio::spawn(delivering),
        }
    }

    fn tell(&self) {
        Signals::tell(&self.signals.connections);
        Signals::tell(&self.signals.views);
    }

    fn place(&self, id: ComputerId) -> Result<Arc<Place>, CommandError> {
        self.kept()
            .iter()
            .find(|kept| kept.place.computer.id == id)
            .map(|kept| Arc::clone(&kept.place))
            .ok_or_else(|| CommandError {
                message: format!("computer {id} is not in the list"),
            })
    }

    fn kept(&self) -> MutexGuard<'_, Vec<Kept>> {
        locked(&self.kept)
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

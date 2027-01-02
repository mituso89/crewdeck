mod about;
mod copying;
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

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crewdeck_git::clone_repository;
use crewdeck_store::Store;
use crewdeck_types::{
    AddComputer, AddedComputer, CommandError, Computer, ComputerConnection, ComputerId,
    ComputerProblem, ComputerView, CoreAnswer, CoreCommand, DeviceId, MessageSent, MessageTo,
    OtherComputer, OtherConversation, ProjectId, RequestId, TaskId, UpdateComputer,
    UpdatedComputer, WaitingMessage,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub(crate) use about::answer_link;
use copying::{KeptCopy, TakeOvers, tell_the_old_one};
use keeper::{FirstLook, Keeper, ask_about};
pub(crate) use link::Link;
use messages::Messages;
use names::ssh_names;
use network::public_host;
pub use noticed::NewCards;
use place::{KeptPart, Place, Seen, Signals};
pub(crate) use problem::LinkProblem;
use saved::SavedComputers;
pub use ssh::SshSetup;
use ssh::computer_address;
use updating::{UPDATE_WAIT, update_there};
pub use wire::{
    CliInstall, CliPackage, LINK_ANSWER_MAX_BYTES, LINK_REQUEST_MAX_BYTES, LinkAnswer, LinkAsk,
    LinkHello, LinkRefusal, LinkRequest, LinkResult, LinkVersion,
};

use crate::Core;
use crate::copies::{CopyFolder, Taken, TakenFolder, TakenParts, prepare_take_over};

const SWITCH_OFF_WAIT: Duration = Duration::from_secs(5);
const MESSAGE_ANSWER_WAIT: Duration = Duration::from_secs(60);

pub struct Computers {
    parts: TakenParts,
    setup: SshSetup,
    device_id: DeviceId,
    store: Arc<Store>,
    saved: SavedComputers,
    messages: Arc<Messages>,
    changing: tokio::sync::Mutex<()>,
    kept: Mutex<Vec<Kept>>,
    take_overs: TakeOvers,
    signals: Signals,
    moving: tokio::sync::Mutex<()>,
    waits_for_copy: watch::Sender<Option<TaskId>>,
}

struct Kept {
    place: Arc<Place>,
    keeping: JoinHandle<()>,
    delivering: JoinHandle<()>,
    telling: Option<JoinHandle<()>>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.keeping.abort();
        self.delivering.abort();
        if let Some(telling) = &self.telling {
            telling.abort();
        }
    }
}

impl Kept {
    async fn end(&mut self) {
        self.keeping.abort();
        self.delivering.abort();
        let _ = (&mut self.keeping).await;
        let _ = (&mut self.delivering).await;
        if let Some(telling) = &mut self.telling {
            telling.abort();
            let _ = telling.await;
        }
    }
}

fn refused(error: impl std::fmt::Display) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

fn taken_of(place: &Place) -> Result<Arc<Taken>, CommandError> {
    place.refuse_not_opened()?;
    place
        .taken
        .clone()
        .ok_or_else(|| refused("the work of this computer was not taken over"))
}

impl Computers {
    #[must_use]
    pub fn new(core: &Core, setup: SshSetup) -> Self {
        let store = Arc::clone(&core.store);
        core.copies.note_taken_over_work_opens();
        Self {
            setup,
            device_id: core.device_id,
            parts: TakenParts::of(core),
            saved: SavedComputers::new(Arc::clone(&store)),
            messages: Arc::new(Messages::new(
                Arc::clone(&store),
                Arc::clone(&core.copies),
                core.device_id,
                MESSAGE_ANSWER_WAIT,
            )),
            store,
            changing: tokio::sync::Mutex::default(),
            kept: Mutex::default(),
            take_overs: TakeOvers::default(),
            signals: Signals::new(),
            moving: tokio::sync::Mutex::default(),
            waits_for_copy: watch::Sender::new(None),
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
        let mut copies = self.saved.copies().await?;
        let computers = self.saved.list().await?;
        let mut taken = HashMap::new();
        for computer in &computers {
            if let Some(copy) = copies.get(&computer.id)
                && copy.take_over_number > 0
            {
                let seen = views.remove(&computer.id);
                let opened = self.open_taken(computer.clone(), seen, copy.copied_at_ms);
                taken.insert(computer.id, opened.await);
            }
        }
        for computer in computers {
            let kept = taken.remove(&computer.id).unwrap_or_else(|| {
                let seen = views.remove(&computer.id);
                let copied = copies.remove(&computer.id).map(|copy| copy.copied_at_ms);
                self.keep(computer, ComputerConnection::Connecting, seen, copied, None)
            });
            self.kept().push(kept);
        }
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
        let place = self.reachable_place(id).await?;
        place.request(self.device_id, command).await
    }

    pub fn subscribe_messages(&self) -> watch::Receiver<u64> {
        self.messages.subscribe()
    }

    pub async fn send_message(&self, input: MessageTo) -> Result<MessageSent, CommandError> {
        let place = self.reachable_place(input.computer_id).await?;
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
                let problem: LinkProblem = problem;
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
        let kept = self.keep(computer, connected, None, None, Some(first));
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
        place.refuse_not_opened()?;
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
        let place = self.place(id)?;
        place.refuse_not_opened()?;
        if let Some(taken) = &place.taken {
            let open = taken.open_tasks().await?;
            if open > 0 {
                return Err(refused(format!(
                    "{} still has {open} unfinished tasks here; finish or cancel them first",
                    place.computer.name
                )));
            }
        }
        if place.copy.keeps() && place.is_live() {
            self.switch_off(&place).await;
        }
        self.saved.remove(id).await?;
        if let Some(mut kept) = self.take_out(id) {
            kept.end().await;
        }
        self.messages.forget(id);
        if let Some(taken) = &place.taken {
            taken.stop().await;
            taken.remove_folder().map_err(refused)?;
        }
        place.copy.remove_folder().await.map_err(refused)?;
        self.tell();
        Ok(self.list())
    }

    fn take_out(&self, id: ComputerId) -> Option<Kept> {
        let mut all = self.kept();
        let at = all.iter().position(|kept| kept.place.computer.id == id)?;
        Some(all.remove(at))
    }

    async fn switch_off(&self, place: &Place) {
        place.copy.switch(false);
        let _ = tokio::time::timeout(SWITCH_OFF_WAIT, place.say_no_copy(self.device_id)).await;
    }

    pub async fn set_copy(
        &self,
        id: ComputerId,
        on: bool,
    ) -> Result<Vec<ComputerView>, CommandError> {
        let _changing = self.changing.lock().await;
        let place = self.place(id)?;
        place.refuse_not_opened()?;
        if place.taken.is_some() {
            return Err(refused("the work of this computer was taken over"));
        }
        if on {
            self.setup.remote_access.require().await?;
        }
        self.saved.set_copy(id, on).await?;
        if on != place.copy.keeps() {
            place.copy.switch(on);
        }
        if !on {
            place.copy.remove_folder().await.map_err(refused)?;
        }
        self.tell();
        Ok(self.list())
    }

    pub async fn take_over(&self, id: ComputerId) -> Result<Vec<ComputerView>, CommandError> {
        self.setup.remote_access.require().await?;
        let _changing = self.changing.lock().await;
        let place = self.place(id)?;
        let name = place.computer.name.clone();
        if place.taken.is_some() || !place.copy.keeps() {
            return Err(refused(format!("there is no copy of {name} to take over")));
        }
        if place.is_live() {
            return Err(refused(format!(
                "{name} is connected, so its work can go on there. Take over is for a computer that is out of reach"
            )));
        }
        if let Some(answer) = place.still_runs() {
            return Err(refused(format!(
                "crewdeck still runs on {name}, so its work cannot be taken over now. {answer}"
            )));
        }
        let copied_at_ms = place.copy.copied_at_ms();
        if let Some(mut kept) = self.take_out(id) {
            kept.end().await;
        }
        let taken = TakenFolder::of(&self.parts.data_dir, id);
        let address = place.computer.address.clone();
        let prepared = async {
            let number = prepare_take_over(&place.copy.folder, &taken, address).await?;
            self.saved.take_over(id, number, name).await
        };
        let kept = match prepared.await {
            Ok(computer) => {
                if let Err(error) = place.copy.remove_folder().await {
                    eprintln!("crewdeck: a used copy could not be removed: {error}");
                }
                self.open_taken(computer, None, copied_at_ms).await
            }
            Err(error) => {
                let computer = place.computer.clone();
                let connection = ComputerConnection::Connecting;
                let kept = self.keep(computer, connection, None, Some(copied_at_ms), None);
                self.kept().push(kept);
                self.tell();
                return Err(error);
            }
        };
        for kept in self.kept().iter() {
            kept.place.copy.due.notify_one();
        }
        self.kept().push(kept);
        self.tell();
        Ok(self.list())
    }

    pub async fn set_project_folder(
        &self,
        id: ComputerId,
        project_id: ProjectId,
        folder: &Path,
        leave_out: bool,
    ) -> Result<Vec<ComputerView>, CommandError> {
        let place = self.place(id)?;
        let taken = taken_of(&place)?;
        taken.set_folder(project_id, folder, leave_out).await?;
        place.refresh(&taken).await;
        Ok(self.list())
    }

    pub async fn clone_project(
        &self,
        id: ComputerId,
        project_id: ProjectId,
        into: &Path,
    ) -> Result<Vec<ComputerView>, CommandError> {
        let place = self.place(id)?;
        let origin = taken_of(&place)?
            .origin_of(project_id)
            .ok_or_else(|| refused("this project has no origin to clone from"))?;
        let name = origin
            .trim_end_matches('/')
            .rsplit(['/', ':', '\\'])
            .next()
            .map(|name| name.trim_end_matches(".git"))
            .filter(|name| !matches!(*name, "" | "." | ".."))
            .ok_or_else(|| refused("the origin of this project names no folder"))?;
        let folder = clone_repository(&origin, &into.join(name))
            .await
            .map_err(refused)?;
        self.set_project_folder(id, project_id, &folder, false)
            .await
    }

    async fn open_taken(
        &self,
        computer: Computer,
        seen: Option<Seen>,
        copied_at_ms: Option<i64>,
    ) -> Kept {
        let folder = TakenFolder::of(&self.parts.data_dir, computer.id);
        match Taken::open(self.parts.clone(), folder, copied_at_ms).await {
            Ok(taken) => {
                self.take_overs.add(&taken);
                let kept = KeptPart {
                    copy: self.kept_copy(computer.id, None),
                    taken: Some(Arc::clone(&taken)),
                    not_opened: None,
                };
                let place = self.new_place(computer, ComputerConnection::Connecting, seen, kept);
                let telling = tell_the_old_one(
                    self.setup.clone(),
                    self.device_id,
                    Arc::clone(&taken),
                    self.signals.clone(),
                );
                Kept {
                    keeping: tokio::spawn(self.keeper(&place).keep_taken(taken)),
                    delivering: self.deliver_to(&place),
                    telling: Some(tokio::spawn(telling)),
                    place,
                }
            }
            Err(error) => {
                let why = format!(
                    "The work that was taken over could not be opened: {}; start crewdeck again to try once more.",
                    error.message.trim_end_matches('.')
                );
                let problem = ComputerConnection::NotConnected {
                    problem: ComputerProblem {
                        message: why.clone(),
                        command: None,
                        update: None,
                        versions_differ: false,
                        still_runs: false,
                    },
                    trying_again: false,
                    public_host: None,
                };
                let kept = KeptPart {
                    copy: self.kept_copy(computer.id, None),
                    taken: None,
                    not_opened: Some(why),
                };
                let place = self.new_place(computer, problem, seen, kept);
                Kept {
                    keeping: tokio::spawn(std::future::pending()),
                    delivering: self.deliver_to(&place),
                    telling: None,
                    place,
                }
            }
        }
    }

    pub async fn stop(&self) {
        let ending: Vec<Kept> = std::mem::take(&mut *self.kept());
        for mut kept in ending {
            kept.end().await;
            kept.place.save().await;
            if let Some(taken) = &kept.place.taken {
                taken.stop().await;
            }
        }
    }

    fn keep(
        &self,
        computer: Computer,
        connection: ComputerConnection,
        seen: Option<Seen>,
        copied: Option<Option<i64>>,
        first: Option<FirstLook>,
    ) -> Kept {
        let kept = KeptPart {
            copy: self.kept_copy(computer.id, copied),
            taken: None,
            not_opened: None,
        };
        let place = self.new_place(computer, connection, seen, kept);
        Kept {
            keeping: tokio::spawn(self.keeper(&place).keep_connected(first)),
            delivering: self.deliver_to(&place),
            telling: None,
            place,
        }
    }

    fn deliver_to(&self, place: &Arc<Place>) -> JoinHandle<()> {
        let messages = Arc::clone(&self.messages);
        let views = self.signals.views.subscribe();
        tokio::spawn(messages.deliver_when_in_reach(Arc::clone(place), views))
    }

    fn kept_copy(&self, id: ComputerId, copied: Option<Option<i64>>) -> KeptCopy {
        KeptCopy::new(CopyFolder::of(&self.parts.data_dir, id), copied)
    }

    fn new_place(
        &self,
        computer: Computer,
        connection: ComputerConnection,
        seen: Option<Seen>,
        kept: KeptPart,
    ) -> Arc<Place> {
        Arc::new(Place::new(
            computer,
            connection,
            seen,
            kept,
            Arc::clone(&self.store),
            self.signals.clone(),
        ))
    }

    fn keeper(&self, place: &Arc<Place>) -> Keeper {
        Keeper {
            setup: self.setup.clone(),
            device_id: self.device_id,
            store: Arc::clone(&self.store),
            place: Arc::clone(place),
            take_overs: self.take_overs.clone(),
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

    async fn reachable_place(&self, id: ComputerId) -> Result<Arc<Place>, CommandError> {
        let place = self.place(id)?;
        if !place.works_here() {
            self.setup.remote_access.require().await?;
        }
        Ok(place)
    }

    fn kept(&self) -> MutexGuard<'_, Vec<Kept>> {
        locked(&self.kept)
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

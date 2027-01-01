mod about;
mod link;
mod names;
mod network;
mod problem;
mod saved;
mod ssh;
mod wire;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crewdeck_store::Store;
use crewdeck_types::{
    AboutComputer, AddComputer, AddedComputer, CommandError, Computer, ComputerConnection,
    ComputerId, ComputerView,
};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

pub(crate) use about::answer_link;
use link::Link;
use names::ssh_names;
use network::public_host;
use problem::{LinkProblem, plain};
use saved::SavedComputers;
pub use ssh::SshSetup;
use ssh::computer_address;
pub use wire::{
    LINK_LINE_MAX_BYTES, LinkAnswer, LinkAsk, LinkHello, LinkRefusal, LinkRequest, LinkResult,
};

const PING_EVERY: Duration = Duration::from_secs(20);
const ABOUT_EVERY: Duration = Duration::from_secs(600);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const LAST_RETRY: Duration = Duration::from_secs(60);

pub struct Computers {
    setup: SshSetup,
    saved: SavedComputers,
    changing: tokio::sync::Mutex<()>,
    kept: Mutex<Vec<Kept>>,
    changed: watch::Sender<u64>,
}

struct Kept {
    computer: Computer,
    connection: Arc<Mutex<ComputerConnection>>,
    wake: Arc<Notify>,
    keeping: JoinHandle<()>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.keeping.abort();
    }
}

impl Computers {
    #[must_use]
    pub fn new(store: Arc<Store>, setup: SshSetup) -> Self {
        Self {
            setup,
            saved: SavedComputers::new(store),
            changing: tokio::sync::Mutex::default(),
            kept: Mutex::default(),
            changed: watch::Sender::new(0),
        }
    }

    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub async fn start(&self) -> Result<(), CommandError> {
        let _changing = self.changing.lock().await;
        for computer in self.saved.list().await? {
            self.keep(computer, ComputerConnection::Connecting, None, None);
        }
        Ok(())
    }

    #[must_use]
    pub fn list(&self) -> Vec<ComputerView> {
        self.kept()
            .iter()
            .map(|kept| ComputerView {
                id: kept.computer.id,
                name: kept.computer.name.clone(),
                address: kept.computer.address.clone(),
                connection: locked(&kept.connection).clone(),
            })
            .collect()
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
            .filter(|name| kept.iter().all(|kept| kept.computer.address != *name))
            .collect())
    }

    pub async fn add(&self, input: &AddComputer) -> Result<AddedComputer, CommandError> {
        let address =
            computer_address(&input.address).map_err(|message| CommandError { message })?;
        self.refuse_listed(&address)?;
        let (first, public_host) = tokio::join!(
            self.first_answer(&address),
            public_host(&self.setup, &address),
        );
        let (link, about) = match first {
            Ok(first) => first,
            Err(problem) => {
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
        self.keep(computer, connected, Some(link), public_host);
        Ok(AddedComputer::Added {
            computers: self.list(),
        })
    }

    fn refuse_listed(&self, address: &str) -> Result<(), CommandError> {
        if self
            .kept()
            .iter()
            .any(|kept| kept.computer.address == address)
        {
            return Err(CommandError {
                message: format!("{address} is already in the list"),
            });
        }
        Ok(())
    }

    async fn first_answer(&self, address: &str) -> Result<(Link, AboutComputer), LinkProblem> {
        let mut link = Link::open(&self.setup, address).await?;
        match link.ask(LinkAsk::About).await? {
            LinkResult::About { about } => Ok((link, shown_about(about))),
            LinkResult::Refused { reason, message } => {
                Err(LinkProblem::of_refusal(address, reason, &message))
            }
            LinkResult::Pong => Err(LinkProblem::broken(address)),
        }
    }

    pub fn check_again(&self, id: ComputerId) -> Result<Vec<ComputerView>, CommandError> {
        {
            let kept = self.kept();
            let kept = kept
                .iter()
                .find(|kept| kept.computer.id == id)
                .ok_or_else(|| not_in_list(id))?;
            show(
                &kept.connection,
                &self.changed,
                ComputerConnection::Connecting,
            );
            kept.wake.notify_one();
        }
        Ok(self.list())
    }

    pub async fn remove(&self, id: ComputerId) -> Result<Vec<ComputerView>, CommandError> {
        let _changing = self.changing.lock().await;
        self.saved.remove(id).await?;
        self.kept().retain(|kept| kept.computer.id != id);
        self.tell();
        Ok(self.list())
    }

    pub async fn stop(&self) {
        let ending: Vec<Kept> = std::mem::take(&mut *self.kept());
        for mut kept in ending {
            kept.keeping.abort();
            let _ = (&mut kept.keeping).await;
        }
    }

    fn keep(
        &self,
        computer: Computer,
        connection: ComputerConnection,
        link: Option<Link>,
        public_host: Option<String>,
    ) {
        let connection = Arc::new(Mutex::new(connection));
        let wake = Arc::new(Notify::new());
        let keeper = Keeper {
            setup: self.setup.clone(),
            address: computer.address.clone(),
            connection: Arc::clone(&connection),
            wake: Arc::clone(&wake),
            changed: self.changed.clone(),
            public_host,
        };
        let kept = Kept {
            computer,
            connection,
            wake,
            keeping: tokio::spawn(keeper.keep_connected(link)),
        };
        self.kept().push(kept);
        self.tell();
    }

    fn tell(&self) {
        self.changed.send_modify(|times| *times += 1);
    }

    fn kept(&self) -> MutexGuard<'_, Vec<Kept>> {
        locked(&self.kept)
    }
}

struct Keeper {
    setup: SshSetup,
    address: String,
    connection: Arc<Mutex<ComputerConnection>>,
    wake: Arc<Notify>,
    changed: watch::Sender<u64>,
    public_host: Option<String>,
}

impl Keeper {
    async fn keep_connected(mut self, mut link: Option<Link>) {
        let mut retry = FIRST_RETRY;
        let mut told = link.as_ref().map(|_| Instant::now());
        loop {
            let opened = match link.take() {
                Some(link) => Ok(link),
                None => {
                    let (opened, public_host) = tokio::join!(
                        Link::open(&self.setup, &self.address),
                        public_host(&self.setup, &self.address),
                    );
                    self.public_host = public_host;
                    opened
                }
            };
            let problem = match opened {
                Ok(link) => {
                    retry = FIRST_RETRY;
                    self.use_link(link, told.take()).await
                }
                Err(problem) => problem,
            };
            self.not_connected(&problem);
            if problem.trying_again_helps() {
                tokio::select! {
                    () = tokio::time::sleep(retry) => retry = (retry * 2).min(LAST_RETRY),
                    () = self.wake.notified() => {}
                }
            } else {
                self.wake.notified().await;
            }
        }
    }

    async fn use_link(&self, mut link: Link, mut told: Option<Instant>) -> LinkProblem {
        loop {
            let is_fresh = told.is_some_and(|at| at.elapsed() < ABOUT_EVERY);
            let ask = if is_fresh {
                LinkAsk::Ping
            } else {
                LinkAsk::About
            };
            match link.ask(ask).await {
                Ok(LinkResult::About { about }) => {
                    told = Some(Instant::now());
                    self.show(ComputerConnection::Connected {
                        about: shown_about(about),
                        public_host: self.public_host.clone(),
                    });
                }
                Ok(LinkResult::Pong) => {}
                Ok(LinkResult::Refused { reason, message }) => {
                    told = None;
                    self.not_connected(&LinkProblem::of_refusal(&self.address, reason, &message));
                }
                Err(problem) => return problem,
            }
            tokio::select! {
                () = tokio::time::sleep(PING_EVERY) => {}
                () = self.wake.notified() => told = None,
                problem = link.broken_while_idle() => return problem,
            }
        }
    }

    fn not_connected(&self, problem: &LinkProblem) {
        self.show(ComputerConnection::NotConnected {
            problem: problem.shown(&self.address),
            trying_again: problem.trying_again_helps(),
            public_host: self.public_host.clone(),
        });
    }

    fn show(&self, connection: ComputerConnection) {
        show(&self.connection, &self.changed, connection);
    }
}

fn show(
    shown: &Mutex<ComputerConnection>,
    changed: &watch::Sender<u64>,
    connection: ComputerConnection,
) {
    let mut shown = locked(shown);
    if *shown != connection {
        *shown = connection;
        drop(shown);
        changed.send_modify(|times| *times += 1);
    }
}

fn shown_about(about: AboutComputer) -> AboutComputer {
    AboutComputer {
        version: plain(&about.version),
        ..about
    }
}

fn not_in_list(id: ComputerId) -> CommandError {
    CommandError {
        message: format!("computer {id} is not in the list"),
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

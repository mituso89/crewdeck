use std::sync::Arc;
use std::time::{Duration, Instant};

use crewdeck_store::Store;
use crewdeck_types::{
    AboutComputer, ComputerConnection, CoreAnswer, CoreCommand, CoreReply, CoreRequest, DeviceId,
    LastView, RequestId,
};

use super::Taken;
use super::about::CHANGE_WAIT;
use super::copying::TakeOvers;
use super::link::Link;
use super::network::public_host;
use super::place::Place;
use super::problem::{LinkProblem, ProblemKind, plain};
use super::ssh::SshSetup;
use super::wire::{LinkAsk, LinkRefusal, LinkResult};

const ABOUT_EVERY: Duration = Duration::from_secs(600);
const ANSWER_WAIT: Duration = Duration::from_secs(45);
const VIEW_WAIT: Duration = Duration::from_secs(180);
const ASK_AGAIN_AFTER_REFUSAL: Duration = Duration::from_secs(20);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const LAST_RETRY: Duration = Duration::from_secs(60);
const LEAST_GAP: Duration = Duration::from_secs(1);
const GAP_FOR_EACH_LOOK: u32 = 3;

pub(super) struct FirstLook {
    pub link: Link,
    pub public_host: Option<String>,
}

pub(super) struct Keeper {
    pub setup: SshSetup,
    pub device_id: DeviceId,
    pub store: Arc<Store>,
    pub place: Arc<Place>,
    pub take_overs: TakeOvers,
}

enum Stopped {
    Refused(LinkProblem),
    Ended(LinkProblem),
}

impl From<LinkProblem> for Stopped {
    fn from(problem: LinkProblem) -> Self {
        Self::Ended(problem)
    }
}

pub(super) async fn ask_about(link: &Link, address: &str) -> Result<AboutComputer, LinkProblem> {
    match about(link, address).await {
        Ok(about) => Ok(about),
        Err(Stopped::Refused(problem) | Stopped::Ended(problem)) => Err(problem),
    }
}

async fn about(link: &Link, address: &str) -> Result<AboutComputer, Stopped> {
    match link.ask_within(LinkAsk::About, ANSWER_WAIT).await? {
        LinkResult::About { about } => Ok(AboutComputer {
            version: plain(&about.version),
            ..about
        }),
        other => Err(unexpected(address, other)),
    }
}

fn unexpected(address: &str, result: LinkResult) -> Stopped {
    match result {
        LinkResult::Refused { reason, message } => {
            Stopped::Refused(LinkProblem::of_refusal(address, reason, &message))
        }
        LinkResult::NotDone { error } => Stopped::Refused(LinkProblem::of_refusal(
            address,
            LinkRefusal::Failed,
            &error.message,
        )),
        LinkResult::About { .. }
        | LinkResult::Changed { .. }
        | LinkResult::Reply { .. }
        | LinkResult::Update { .. }
        | LinkResult::Copy { .. } => Stopped::Ended(LinkProblem::broken(address)),
    }
}

impl Keeper {
    fn address(&self) -> &str {
        &self.place.computer.address
    }

    pub async fn keep_taken(self, taken: Arc<Taken>) {
        loop {
            let link = Arc::new(Link::here(&self.place.computer.name, Arc::clone(&taken)));
            let problem = self.use_link(link, None, None).await;
            self.not_connected(&problem, None).await;
            tokio::time::sleep(FIRST_RETRY).await;
        }
    }

    pub async fn keep_connected(self, mut first: Option<FirstLook>) {
        let mut retry = FIRST_RETRY;
        loop {
            let told = first.as_ref().map(|_| Instant::now());
            let (opened, public_host) = match first.take() {
                Some(FirstLook { link, public_host }) => (Ok(link), public_host),
                None => tokio::join!(
                    Link::open(&self.setup, self.address()),
                    public_host(&self.setup, self.address()),
                ),
            };
            let problem = match opened {
                Ok(link) => {
                    retry = FIRST_RETRY;
                    let link = Arc::new(link);
                    let store = Arc::clone(&self.store);
                    tokio::select! {
                        problem = self.use_link(Arc::clone(&link), told, public_host.as_deref()) => problem,
                        () = self.place.keep_copy(&link, self.device_id, &store, &self.take_overs) => LinkProblem::lost(self.address()),
                    }
                }
                Err(problem) => problem,
            };
            self.not_connected(&problem, public_host.as_deref()).await;
            if problem.trying_again_helps() {
                tokio::select! {
                    () = tokio::time::sleep(retry) => retry = (retry * 2).min(LAST_RETRY),
                    () = self.place.wake.notified() => {}
                }
            } else if problem.kind == ProblemKind::OffByPolicy {
                tokio::select! {
                    () = self.setup.remote_access.until_allowed() => {}
                    () = self.place.wake.notified() => {}
                }
            } else {
                self.place.wake.notified().await;
            }
        }
    }

    async fn use_link(
        &self,
        link: Arc<Link>,
        mut told: Option<Instant>,
        public_host: Option<&str>,
    ) -> LinkProblem {
        let mut mark = None;
        loop {
            let step = async {
                if !told.is_some_and(|at| at.elapsed() < ABOUT_EVERY) {
                    let about = about(&link, self.address()).await?;
                    told = Some(Instant::now());
                    self.place.show(ComputerConnection::Connected {
                        about,
                        public_host: public_host.map(str::to_owned),
                    });
                }
                self.look(&link, &mut mark).await
            };
            let stopped = tokio::select! {
                stopped = step => stopped,
                () = self.place.wake.notified() => {
                    told = None;
                    continue;
                }
                problem = link.ended() => return problem,
            };
            match stopped {
                Ok(()) => {}
                Err(Stopped::Ended(problem)) => return problem,
                Err(Stopped::Refused(problem)) => {
                    told = None;
                    mark = None;
                    self.not_connected(&problem, public_host).await;
                    tokio::select! {
                        () = tokio::time::sleep(ASK_AGAIN_AFTER_REFUSAL) => {}
                        () = self.place.wake.notified() => {}
                        problem = link.ended() => return problem,
                    }
                }
            }
        }
    }

    async fn look(&self, link: &Arc<Link>, mark: &mut Option<String>) -> Result<(), Stopped> {
        let ask = LinkAsk::Changed {
            after: mark.clone(),
        };
        let now = match link.ask_within(ask, CHANGE_WAIT + ANSWER_WAIT).await? {
            LinkResult::Changed { mark } => mark,
            other => return Err(unexpected(self.address(), other)),
        };
        if mark.as_ref() != Some(&now) || !self.place.is_live() {
            let started = Instant::now();
            let view = self.last_view(link).await?;
            self.place.looked(link, view).await;
            *mark = Some(now);
            self.place.save_when_due().await;
            let gap = LEAST_GAP.max(started.elapsed() * GAP_FOR_EACH_LOOK);
            tokio::select! {
                () = tokio::time::sleep(gap) => {}
                () = self.place.look_again.notified() => {}
            }
        } else {
            self.place.heard();
            self.place.save_when_due().await;
        }
        Ok(())
    }

    async fn last_view(&self, link: &Link) -> Result<LastView, Stopped> {
        let (snapshot, conversation) = tokio::try_join!(
            self.read(link, CoreCommand::Snapshot),
            self.read(link, CoreCommand::Conversation),
        )?;
        match (snapshot, conversation) {
            (CoreAnswer::Snapshot(snapshot), CoreAnswer::Conversation(conversation)) => {
                Ok(LastView {
                    snapshot,
                    conversation,
                })
            }
            _ => Err(LinkProblem::broken(self.address()).into()),
        }
    }

    async fn read(&self, link: &Link, command: CoreCommand) -> Result<CoreAnswer, Stopped> {
        let request = Box::new(CoreRequest {
            id: RequestId::new(),
            device_id: self.device_id,
            command,
        });
        match link
            .ask_within(LinkAsk::Request { request }, VIEW_WAIT)
            .await?
        {
            LinkResult::Reply { reply } => match *reply {
                CoreReply::Done { answer } => Ok(answer),
                CoreReply::AlreadyDone { .. } | CoreReply::Unfinished { .. } => {
                    Err(LinkProblem::broken(self.address()).into())
                }
            },
            other => Err(unexpected(self.address(), other)),
        }
    }

    async fn not_connected(&self, problem: &LinkProblem, public_host: Option<&str>) {
        self.place.lost(ComputerConnection::NotConnected {
            problem: problem.shown(self.address()),
            trying_again: problem.trying_again_helps(),
            public_host: public_host.map(str::to_owned),
        });
        self.place.save().await;
    }
}

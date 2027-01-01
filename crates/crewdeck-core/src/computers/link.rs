use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewdeck_process::{KeptOutput, ProcessTree, read_kept};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::about::answer_ask;
use super::problem::LinkProblem;
use super::ssh::{SshSetup, says_not_found};
use super::updating::version_problem;
use super::wire::{
    LINK_ANSWER_MAX_BYTES, LINK_HELLO_MAX_BYTES, LINK_REQUEST_MAX_BYTES, LinkAnswer, LinkAsk,
    LinkHello, LinkRequest, LinkResult,
};
use super::{Taken, locked};

const OPEN_WAIT: Duration = Duration::from_secs(60);
const END_WAIT: Duration = Duration::from_secs(5);
const ERRORS_MAX_BYTES: usize = 8 * 1024;
const LINES_BEFORE_HELLO: usize = 200;
const LINES_ON_THE_WAY: usize = 16;

#[derive(Default)]
struct Asked {
    last_id: u64,
    waiting: HashMap<u64, oneshot::Sender<LinkResult>>,
}

pub(crate) struct Link {
    address: String,
    way: Way,
}

enum Way {
    Ssh(Running),
    Here(Arc<Taken>),
}

struct Running {
    lines: mpsc::Sender<Vec<u8>>,
    asked: Arc<Mutex<Asked>>,
    ended: watch::Receiver<Option<LinkProblem>>,
    running: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.running.abort();
    }
}

impl Link {
    pub(super) async fn open(setup: &SshSetup, address: &str) -> Result<Self, LinkProblem> {
        let (link, hello) = Self::reach(setup, address).await?;
        match hello.outdated() {
            None => Ok(link),
            Some(outdated) => Err(version_problem(&link, &outdated).await),
        }
    }

    pub(super) async fn reach(
        setup: &SshSetup,
        address: &str,
    ) -> Result<(Self, LinkHello), LinkProblem> {
        let ssh = setup.ready().await?;
        let mut tree = ssh.start(address)?;
        let (Some(input), Some(output), Some(errors)) =
            (tree.stdin(), tree.stdout(), tree.stderr())
        else {
            return Err(LinkProblem::lost(address));
        };
        let mut opening = Opening {
            address,
            tree,
            output: BufReader::new(output),
            errors: tokio::spawn(read_kept(errors, ERRORS_MAX_BYTES)),
        };
        let hello = tokio::time::timeout(OPEN_WAIT, opening.greeting())
            .await
            .unwrap_or_else(|_| Err(LinkProblem::too_slow(address)))?;
        let Opening { tree, output, .. } = opening;
        Ok((Self::running(address, tree, input, output), hello))
    }

    fn running(
        address: &str,
        tree: ProcessTree,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    ) -> Self {
        let asked = Arc::new(Mutex::new(Asked::default()));
        let (lines, to_send) = mpsc::channel(LINES_ON_THE_WAY);
        let (end, ended) = watch::channel(None);
        let name = address.to_owned();
        let answered = Arc::clone(&asked);
        let running = tokio::spawn(async move {
            let _tree = tree;
            let problem = tokio::select! {
                () = send_lines(input, to_send) => LinkProblem::lost(&name),
                problem = take_answers(&name, output, &answered) => problem,
            };
            end.send_replace(Some(problem));
            locked(&answered).waiting.clear();
        });
        Self {
            address: address.to_owned(),
            way: Way::Ssh(Running {
                lines,
                asked,
                ended,
                running,
            }),
        }
    }

    pub(crate) fn address(&self) -> &str {
        &self.address
    }

    pub(super) fn here(name: &str, taken: Arc<Taken>) -> Self {
        Self {
            address: name.to_owned(),
            way: Way::Here(taken),
        }
    }

    pub(super) async fn ask(&self, ask: LinkAsk) -> Result<LinkResult, LinkProblem> {
        let running = match &self.way {
            Way::Ssh(running) => running,
            Way::Here(taken) => {
                return Ok(answer_ask(ask, &taken.core, taken.closing.subscribe()).await);
            }
        };
        let (reply, answer) = oneshot::channel();
        let id = {
            let mut asked = locked(&running.asked);
            asked.last_id += 1;
            let id = asked.last_id;
            asked.waiting.insert(id, reply);
            id
        };
        let sent = self.send(running, &LinkRequest { id, ask }).await;
        if let Err(problem) = sent {
            locked(&running.asked).waiting.remove(&id);
            return Err(problem);
        }
        tokio::select! {
            biased;
            answer = answer => match answer {
                Ok(answer) => Ok(answer),
                Err(_) => Err(self.ended().await),
            },
            problem = self.ended() => Err(problem),
        }
    }

    pub(crate) async fn ask_within(
        &self,
        ask: LinkAsk,
        wait: Duration,
    ) -> Result<LinkResult, LinkProblem> {
        tokio::time::timeout(wait, self.ask(ask))
            .await
            .unwrap_or_else(|_| Err(LinkProblem::too_slow(&self.address)))
    }

    async fn send(&self, running: &Running, request: &LinkRequest) -> Result<(), LinkProblem> {
        let mut line = serde_json::to_vec(request)
            .map_err(|error| LinkProblem::not_sent(&self.address, &error))?;
        line.push(b'\n');
        if line.len() > LINK_REQUEST_MAX_BYTES {
            return Err(LinkProblem::too_large(&self.address));
        }
        match running.lines.send(line).await {
            Ok(()) => Ok(()),
            Err(_) => Err(self.ended().await),
        }
    }

    pub(super) async fn ended(&self) -> LinkProblem {
        let mut ended = match &self.way {
            Way::Ssh(running) => running.ended.clone(),
            Way::Here(_) => return std::future::pending().await,
        };
        match ended.wait_for(Option::is_some).await {
            Ok(problem) => problem.clone(),
            Err(_) => None,
        }
        .unwrap_or_else(|| LinkProblem::lost(&self.address))
    }
}

struct Opening<'a> {
    address: &'a str,
    tree: ProcessTree,
    output: BufReader<ChildStdout>,
    errors: JoinHandle<KeptOutput>,
}

impl Opening<'_> {
    async fn greeting(&mut self) -> Result<LinkHello, LinkProblem> {
        for _ in 0..LINES_BEFORE_HELLO {
            let Some(line) = next_line(&mut self.output, LINK_HELLO_MAX_BYTES).await else {
                return Err(self.ended().await);
            };
            if says_not_found(&String::from_utf8_lossy(&line)) {
                return Err(LinkProblem::no_cli(self.address));
            }
            if let Some(hello) = parsed::<LinkHello>(&line) {
                return Ok(hello);
            }
        }
        Err(LinkProblem::broken(self.address))
    }

    async fn ended(&mut self) -> LinkProblem {
        let ended = async {
            let status = self.tree.exited().await.ok();
            let errors = (&mut self.errors).await.unwrap_or_default();
            (status.and_then(|status| status.code()), errors.text())
        };
        match tokio::time::timeout(END_WAIT, ended).await {
            Ok((exit, errors)) => LinkProblem::of_ended_ssh(self.address, exit, &errors),
            Err(_) => LinkProblem::lost(self.address),
        }
    }
}

async fn send_lines(mut input: ChildStdin, mut lines: mpsc::Receiver<Vec<u8>>) {
    while let Some(line) = lines.recv().await {
        if input.write_all(&line).await.is_err() || input.flush().await.is_err() {
            return;
        }
    }
}

async fn take_answers(
    address: &str,
    mut output: BufReader<ChildStdout>,
    asked: &Mutex<Asked>,
) -> LinkProblem {
    while let Some(line) = next_line(&mut output, LINK_ANSWER_MAX_BYTES).await {
        let Some(LinkAnswer { id, result }) = parsed(&line) else {
            return LinkProblem::broken(address);
        };
        let Some(reply) = locked(asked).waiting.remove(&id) else {
            return LinkProblem::broken(address);
        };
        let _ = reply.send(result);
    }
    LinkProblem::lost(address)
}

async fn next_line(output: &mut BufReader<ChildStdout>, most: usize) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    output
        .take(u64::try_from(most).unwrap_or(u64::MAX))
        .read_until(b'\n', &mut line)
        .await
        .ok()?;
    (line.last() == Some(&b'\n')).then_some(line)
}

fn parsed<T: DeserializeOwned>(line: &[u8]) -> Option<T> {
    serde_json::from_slice(line).ok()
}

use std::time::Duration;

use crewdeck_process::{KeptOutput, ProcessTree, read_kept};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::task::JoinHandle;

use super::network::public_host;
use super::problem::LinkProblem;
use super::ssh::{SshSetup, says_not_found};
use super::wire::{LINK_LINE_MAX_BYTES, LinkAnswer, LinkAsk, LinkHello, LinkRequest, LinkResult};

const OPEN_WAIT: Duration = Duration::from_secs(60);
const ANSWER_WAIT: Duration = Duration::from_secs(45);
const END_WAIT: Duration = Duration::from_secs(5);
const ERRORS_MAX_BYTES: usize = 8 * 1024;
const LINES_BEFORE_HELLO: usize = 200;

pub(super) struct Link {
    address: String,
    tree: ProcessTree,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    errors: JoinHandle<KeptOutput>,
    last_id: u64,
    pub public_host: Option<String>,
}

impl Link {
    pub async fn open(setup: &SshSetup, address: &str) -> Result<Self, LinkProblem> {
        let ssh = setup.ready().await?;
        let mut tree = ssh.start(address)?;
        let (Some(input), Some(output), Some(errors)) =
            (tree.stdin(), tree.stdout(), tree.stderr())
        else {
            return Err(LinkProblem::lost(address));
        };
        let mut link = Self {
            address: address.to_owned(),
            tree,
            input,
            output: BufReader::new(output),
            errors: tokio::spawn(read_kept(errors, ERRORS_MAX_BYTES)),
            last_id: 0,
            public_host: None,
        };
        let (greeted, public_host) = tokio::join!(
            tokio::time::timeout(OPEN_WAIT, link.greeting()),
            public_host(&ssh, address),
        );
        greeted.unwrap_or_else(|_| Err(LinkProblem::too_slow(address)))?;
        link.public_host = public_host;
        Ok(link)
    }

    async fn greeting(&mut self) -> Result<(), LinkProblem> {
        for _ in 0..LINES_BEFORE_HELLO {
            let Some(line) = self.line().await else {
                return Err(self.ended().await);
            };
            if says_not_found(&String::from_utf8_lossy(&line)) {
                return Err(LinkProblem::no_cli(&self.address));
            }
            if let Some(hello) = parsed::<LinkHello>(&line) {
                return LinkProblem::of_versions(&self.address, &hello).map_or(Ok(()), Err);
            }
        }
        Err(LinkProblem::broken(&self.address))
    }

    async fn ended(&mut self) -> LinkProblem {
        let ended = async {
            let status = self.tree.exited().await.ok();
            let errors = (&mut self.errors).await.unwrap_or_default();
            (status.and_then(|status| status.code()), errors.text())
        };
        match tokio::time::timeout(END_WAIT, ended).await {
            Ok((exit, errors)) => LinkProblem::of_ended_ssh(&self.address, exit, &errors),
            Err(_) => LinkProblem::lost(&self.address),
        }
    }

    pub async fn ask(&mut self, ask: LinkAsk) -> Result<LinkResult, LinkProblem> {
        self.last_id += 1;
        let id = self.last_id;
        let mut line = serde_json::to_vec(&LinkRequest { id, ask })
            .map_err(|error| LinkProblem::not_sent(&self.address, &error))?;
        line.push(b'\n');
        let answer = async {
            self.input.write_all(&line).await.ok()?;
            self.input.flush().await.ok()?;
            self.line().await
        };
        let Ok(answer) = tokio::time::timeout(ANSWER_WAIT, answer).await else {
            return Err(LinkProblem::too_slow(&self.address));
        };
        let answer = answer.ok_or_else(|| LinkProblem::lost(&self.address))?;
        match parsed::<LinkAnswer>(&answer) {
            Some(answer) if answer.id == id => Ok(answer.result),
            _ => Err(LinkProblem::broken(&self.address)),
        }
    }

    pub async fn broken_while_idle(&mut self) -> LinkProblem {
        match self.output.fill_buf().await {
            Ok(unasked) if !unasked.is_empty() => LinkProblem::broken(&self.address),
            Ok(_) | Err(_) => LinkProblem::lost(&self.address),
        }
    }

    async fn line(&mut self) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        let most = u64::try_from(LINK_LINE_MAX_BYTES).unwrap_or(u64::MAX);
        (&mut self.output)
            .take(most)
            .read_until(b'\n', &mut line)
            .await
            .ok()?;
        (line.last() == Some(&b'\n')).then_some(line)
    }
}

fn parsed<T: DeserializeOwned>(line: &[u8]) -> Option<T> {
    serde_json::from_slice(line).ok()
}

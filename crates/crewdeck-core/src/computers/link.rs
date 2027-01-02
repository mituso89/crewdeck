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
use crate::RemoteAccess;

const OPEN_WAIT: Duration = Duration::from_secs(60);
const END_WAIT: Duration = Duration::from_secs(5);
const ERRORS_MAX_BYTES: usize = 8 * 1024;
const LINES_BEFORE_HELLO: usize = 200;
const HELLO_START: &[u8] = br#"{"crewdeckLink":"#;
const LINES_ON_THE_WAY: usize = 16;
const WRITTEN_AT_ONCE: usize = 64 * 1024;

#[derive(Default)]
struct Asked {
    last_id: u64,
    waiting: HashMap<u64, oneshot::Sender<LinkResult>>,
}

struct Line {
    bytes: Vec<u8>,
    written: oneshot::Sender<()>,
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
    lines: mpsc::Sender<Line>,
    progress: watch::Receiver<u64>,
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
        let ssh = setup.ready(address).await?;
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
        let access = setup.remote_access.clone();
        Ok((Self::running(address, tree, input, output, access), hello))
    }

    fn running(
        address: &str,
        tree: ProcessTree,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
        access: RemoteAccess,
    ) -> Self {
        let asked = Arc::new(Mutex::new(Asked::default()));
        let (lines, to_send) = mpsc::channel(LINES_ON_THE_WAY);
        let (moved, progress) = watch::channel(0);
        let (end, ended) = watch::channel(None);
        let name = address.to_owned();
        let answered = Arc::clone(&asked);
        let running = tokio::spawn(async move {
            let _tree = tree;
            let problem = tokio::select! {
                () = send_lines(input, to_send, &moved) => LinkProblem::lost(&name),
                problem = take_answers(&name, output, &answered) => problem,
                why = access.until_turned_off() => LinkProblem::off_by_policy(&name, &why),
            };
            end.send_replace(Some(problem));
            locked(&answered).waiting.clear();
        });
        Self {
            address: address.to_owned(),
            way: Way::Ssh(Running {
                lines,
                progress,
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
        self.ask_and_tell(ask, oneshot::channel().0).await
    }

    async fn ask_and_tell(
        &self,
        ask: LinkAsk,
        written: oneshot::Sender<()>,
    ) -> Result<LinkResult, LinkProblem> {
        let running = match &self.way {
            Way::Ssh(running) => running,
            Way::Here(taken) => {
                drop(written);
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
        let sent = self.send(running, &LinkRequest { id, ask }, written).await;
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
        let (written, is_written) = oneshot::channel();
        tokio::select! {
            biased;
            answer = self.ask_and_tell(ask, written) => answer,
            () = self.too_slow(is_written, wait) => Err(LinkProblem::too_slow(&self.address)),
        }
    }

    async fn too_slow(&self, is_written: oneshot::Receiver<()>, wait: Duration) {
        let Way::Ssh(running) = &self.way else {
            return tokio::time::sleep(wait).await;
        };
        let mut progress = running.progress.clone();
        progress.mark_unchanged();
        let stalled = async {
            while matches!(
                tokio::time::timeout(wait, progress.changed()).await,
                Ok(Ok(()))
            ) {}
        };
        tokio::select! {
            _ = is_written => tokio::time::sleep(wait).await,
            () = stalled => {}
        }
    }

    async fn send(
        &self,
        running: &Running,
        request: &LinkRequest,
        written: oneshot::Sender<()>,
    ) -> Result<(), LinkProblem> {
        let mut bytes = serde_json::to_vec(request)
            .map_err(|error| LinkProblem::not_sent(&self.address, &error))?;
        bytes.push(b'\n');
        if bytes.len() > LINK_REQUEST_MAX_BYTES {
            return Err(LinkProblem::too_large(&self.address));
        }
        match running.lines.send(Line { bytes, written }).await {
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
            if let Some(hello) = hello_in(&line) {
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

async fn send_lines(
    mut input: ChildStdin,
    mut lines: mpsc::Receiver<Line>,
    moved: &watch::Sender<u64>,
) {
    while let Some(Line { bytes, written }) = lines.recv().await {
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            let part = &rest[..rest.len().min(WRITTEN_AT_ONCE)];
            let Ok(sent @ 1..) = input.write(part).await else {
                return;
            };
            rest = &rest[sent..];
            moved.send_modify(|times| *times += 1);
        }
        if input.flush().await.is_err() {
            return;
        }
        let _ = written.send(());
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

fn hello_in(line: &[u8]) -> Option<LinkHello> {
    parsed(line).or_else(|| {
        let start = line
            .windows(HELLO_START.len())
            .position(|part| part == HELLO_START)?;
        parsed(&line[start..])
    })
}

fn parsed<T: DeserializeOwned>(line: &[u8]) -> Option<T> {
    serde_json::from_slice(line).ok()
}

#[cfg(all(test, unix))]
#[expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::Instant;

    use crewdeck_types::{
        AboutComputer, CoreCommand, CoreRequest, DeviceId, ProjectId, RequestId, SubmitText,
    };
    use tempfile::TempDir;

    use super::super::wire::LinkVersion;
    use super::*;

    const WAIT: Duration = Duration::from_secs(1);
    const LONG: Duration = Duration::from_secs(20);
    const LARGE: usize = 2 * 1024 * 1024;

    fn answer(id: u64, result: LinkResult) -> String {
        serde_json::to_string(&LinkAnswer { id, result }).unwrap()
    }

    fn about() -> LinkResult {
        LinkResult::About {
            about: AboutComputer {
                version: "0.7.0".to_owned(),
                agents: Vec::new(),
                free_disk_bytes: None,
                missing: Vec::new(),
            },
        }
    }

    fn message(bytes: usize) -> LinkAsk {
        LinkAsk::Request {
            request: Box::new(CoreRequest {
                id: RequestId::new(),
                device_id: DeviceId::new(),
                command: CoreCommand::SubmitText(SubmitText {
                    project_id: ProjectId::new(),
                    text: "x".repeat(bytes),
                    attachments: Vec::new(),
                }),
            }),
        }
    }

    async fn link_to(script: impl Fn(&Path) -> String) -> (TempDir, Link) {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("ssh");
        let hello = serde_json::to_string(&LinkVersion::of_this_crewdeck()).unwrap();
        let text = format!("#!/bin/sh\necho '{hello}'\n{}\n", script(dir.path()));
        fs::write(&program, text).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let setup = SshSetup {
            program,
            user_config: None,
            system_config: None,
            folder: dir.path().join("computers"),
            remote_access: RemoteAccess::only_from(dir.path().join("policy.json")),
        };
        let link = Link::open(&setup, "box").await.unwrap();
        (dir, link)
    }

    #[tokio::test]
    async fn a_long_upload_ends_neither_its_own_ask_nor_the_one_behind_it() {
        let changed = LinkResult::Changed {
            mark: "one".to_owned(),
        };
        let (_dir, link) = link_to(|dir| {
            format!(
                "cd '{}'\nwhile dd bs=65536 count=1 2>/dev/null >> asked; [ \"$(wc -l < asked)\" -lt 2 ]; do sleep 0.1; done\necho '{}'\necho '{}'\ncat > /dev/null",
                dir.display(),
                answer(1, about()),
                answer(2, changed.clone()),
            )
        })
        .await;
        let started = Instant::now();
        let (uploaded, behind) = tokio::join!(
            link.ask_within(message(LARGE), WAIT),
            link.ask_within(LinkAsk::Changed { after: None }, WAIT),
        );
        assert!(started.elapsed() > WAIT * 2, "{:?}", started.elapsed());
        assert!(uploaded.is_ok_and(|result| result == about()));
        assert!(behind.is_ok_and(|result| result == changed));
    }

    #[tokio::test]
    async fn a_side_that_never_reads_ends_the_ask() {
        let (_dir, link) = link_to(|_| "exec sleep 60".to_owned()).await;
        let asked = tokio::time::timeout(LONG, link.ask_within(message(LARGE), WAIT));
        let problem = asked.await.unwrap().err().unwrap();
        assert_eq!(problem, LinkProblem::too_slow("box"));
    }

    #[tokio::test]
    async fn answers_to_other_asks_do_not_keep_an_unanswered_one_waiting() {
        let (_dir, link) = link_to(|_| {
            let answered = answer(7, about()).replace("7", "'$id'");
            format!(
                "while read -r line; do id=${{line#*:}}; id=${{id%%,*}}; case \"$line\" in *'\"kind\":\"about\"'*) echo '{answered}' ;; esac; done"
            )
        })
        .await;
        let others = async {
            loop {
                assert!(link.ask_within(LinkAsk::About, LONG).await.is_ok());
                tokio::time::sleep(WAIT / 10).await;
            }
        };
        let unanswered = tokio::time::timeout(LONG, link.ask_within(message(1), WAIT));
        tokio::select! {
            () = others => {}
            asked = unanswered => {
                assert_eq!(asked.unwrap().err().unwrap(), LinkProblem::too_slow("box"));
            }
        }
    }
}

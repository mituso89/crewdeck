use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::{
    AgentProfile, DevinAuthStatus, command_search_path, devin_auth_status, resolve_command,
    resolve_launch,
};
use crewdeck_types::{AboutComputer, AgentKind, AgentStatus, ComputerAgent, ComputerTool};
use tokio::sync::watch;

use super::wire::{LinkAsk, LinkRefusal, LinkResult};
use crate::door::computers_are_let_in;
use crate::{AgentProfiles, Core};

const TOOLS: [(ComputerTool, &str); 2] = [(ComputerTool::Git, "git"), (ComputerTool::Gh, "gh")];

pub(super) const CHANGE_WAIT: Duration = Duration::from_secs(20);

async fn turned_off(core: &Core) -> Option<LinkResult> {
    let (reason, error) = match core.remote_access.require().await {
        Err(error) => (LinkRefusal::OffByPolicy, error),
        Ok(()) => (
            LinkRefusal::TurnedOff,
            computers_are_let_in(core).await.err()?,
        ),
    };
    Some(LinkResult::Refused {
        reason,
        message: error.message,
    })
}

pub(crate) async fn answer_link(
    ask: LinkAsk,
    core: &Arc<Core>,
    closing: watch::Receiver<bool>,
) -> LinkResult {
    if let Some(refused) = turned_off(core).await {
        return refused;
    }
    let waits = matches!(ask, LinkAsk::Changed { .. });
    let result = answer_ask(ask, core, closing).await;
    if waits {
        turned_off(core).await.unwrap_or(result)
    } else {
        result
    }
}

pub(super) async fn answer_ask(
    ask: LinkAsk,
    core: &Arc<Core>,
    closing: watch::Receiver<bool>,
) -> LinkResult {
    match ask {
        LinkAsk::Changed { after } => LinkResult::Changed {
            mark: next_mark(core, after, closing).await,
        },
        LinkAsk::Copy { from, ask } => match core.copies.answer(from, *ask).await {
            Ok(answer) => LinkResult::Copy {
                answer: Box::new(answer),
            },
            Err(error) => LinkResult::NotDone { error },
        },
        LinkAsk::Request { request } => match core.carry_out(*request).await {
            Ok(reply) => LinkResult::Reply {
                reply: Box::new(reply),
            },
            Err(error) => LinkResult::NotDone { error },
        },
        LinkAsk::Update { start } => LinkResult::Update {
            app: core.host.update(start),
            cli: None,
        },
        LinkAsk::About => LinkResult::About {
            about: about_this_computer(&core.profiles, &core.data_dir).await,
        },
    }
}

async fn next_mark(
    core: &Core,
    after: Option<String>,
    mut closing: watch::Receiver<bool>,
) -> String {
    let mut changes = core.store.subscribe_changes();
    let mut wanted = core.copies.wanted();
    let mut mark = core.mark(*changes.borrow_and_update(), *wanted.borrow_and_update());
    let changed = async {
        while after.as_ref() == Some(&mark) {
            let told = tokio::select! {
                told = changes.changed() => told,
                told = wanted.changed() => told,
            };
            if told.is_err() {
                return;
            }
            mark = core.mark(*changes.borrow_and_update(), *wanted.borrow_and_update());
        }
    };
    tokio::select! {
        () = changed => {}
        () = tokio::time::sleep(CHANGE_WAIT) => {}
        _ = closing.wait_for(|closing| *closing) => {}
    }
    mark
}

async fn about_this_computer(profiles: &AgentProfiles, data_dir: &Path) -> AboutComputer {
    let mut agents = Vec::new();
    for profile in &profiles.crew {
        agents.push(ComputerAgent {
            agent: profile.agent,
            status: agent_status(profile, &profiles.claude_program).await,
        });
    }
    let mut missing = Vec::new();
    for (tool, program) in TOOLS {
        if command_search_path(program).await.is_none() {
            missing.push(tool);
        }
    }
    AboutComputer {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        agents,
        free_disk_bytes: free_disk_bytes(data_dir),
        missing,
    }
}

async fn agent_status(profile: &AgentProfile, claude_program: &Path) -> AgentStatus {
    let Ok(launch) = resolve_launch(profile).await else {
        return AgentStatus::NotInstalled;
    };
    match profile.agent {
        AgentKind::Devin => match devin_auth_status(&launch.program, &launch.path_env).await {
            DevinAuthStatus::SignedIn => AgentStatus::SignedIn,
            DevinAuthStatus::SignedOut => AgentStatus::NeedsSignIn,
            DevinAuthStatus::CheckFailed => AgentStatus::Unknown,
        },
        AgentKind::Claude if resolve_command(claude_program).await.is_err() => {
            AgentStatus::NotInstalled
        }
        AgentKind::Claude | AgentKind::Codex => AgentStatus::Unknown,
    }
}

#[cfg(unix)]
fn free_disk_bytes(folder: &Path) -> Option<u64> {
    let disk = rustix::fs::statvfs(folder).ok()?;
    disk.f_bavail.checked_mul(disk.f_frsize)
}

#[cfg(not(unix))]
fn free_disk_bytes(_folder: &Path) -> Option<u64> {
    None
}

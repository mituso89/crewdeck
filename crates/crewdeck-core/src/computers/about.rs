use std::path::Path;
use std::sync::Arc;

use crewdeck_acp::{
    AgentProfile, DevinAuthStatus, command_search_path, devin_auth_status, resolve_command,
    resolve_launch,
};
use crewdeck_store::{Reader, Store};
use crewdeck_types::{AboutComputer, AgentKind, AgentStatus, ComputerAgent, ComputerTool};

use super::wire::{LinkAsk, LinkRefusal, LinkResult};
use crate::{AgentProfiles, read};

const TOOLS: [(ComputerTool, &str); 2] = [(ComputerTool::Git, "git"), (ComputerTool::Gh, "gh")];

async fn lets_computers_in(store: &Arc<Store>) -> bool {
    read(store, Reader::lets_computers_in)
        .await
        .unwrap_or(false)
}

pub async fn answer_link(
    ask: LinkAsk,
    store: &Arc<Store>,
    profiles: &AgentProfiles,
    data_dir: &Path,
) -> LinkResult {
    if !lets_computers_in(store).await {
        return LinkResult::Refused {
            reason: LinkRefusal::TurnedOff,
            message: String::new(),
        };
    }
    match ask {
        LinkAsk::Ping => LinkResult::Pong,
        LinkAsk::About => LinkResult::About {
            about: about_this_computer(profiles, data_dir).await,
        },
    }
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

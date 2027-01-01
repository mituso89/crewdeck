use std::path::Path;
use std::time::Duration;

use crewdeck_acp::{
    AcpRuntime, AgentProfile, AgentRuntime, CheckRequest, DevinAuthStatus, DroppedAgents,
    Error as AcpError, LaunchResolution, OldNode, SignInState, devin_auth_status, find_old_node,
    resolve_launch,
};
use crewdeck_types::{
    AgentKind, AgentModelOption, AgentStatus, AgentStatusView, CommandError, PictureSupport,
    ProjectId, picture_refusal,
};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::{Core, read};

const AGENT_CHECK_TIMEOUT: Duration = Duration::from_secs(90);
const PICTURE_CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const UNKNOWN_SIGN_IN_DETAIL: &str = "Unknown - open a session to check";
const DEVIN_NOT_SIGNED_IN_DETAIL: &str = "Devin is not signed in.";

#[derive(Debug, Default)]
pub struct AgentChecks {
    quit: CancellationToken,
    running: TaskTracker,
    dropped: DroppedAgents,
}

impl AgentChecks {
    pub(crate) fn runtime(&self, profile: AgentProfile) -> AcpRuntime {
        AcpRuntime::new(profile).dropping_agents_into(self.dropped.clone())
    }

    pub async fn unless_quit<T>(&self, check: impl Future<Output = T>) -> Result<T, CommandError> {
        self.running
            .track_future(self.quit.run_until_cancelled(check))
            .await
            .ok_or_else(|| CommandError {
                message: "crewdeck is quitting".to_owned(),
            })
    }

    pub async fn stop(&self) {
        self.quit.cancel();
        self.running.close();
        self.running.wait().await;
        self.dropped.ended().await;
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sign_in_command(agent: AgentKind) -> String {
    match agent {
        AgentKind::Devin => "devin auth login".to_owned(),
        AgentKind::Claude => "claude auth login".to_owned(),
        AgentKind::Codex => "codex login".to_owned(),
    }
}

fn status_view(
    agent: AgentKind,
    status: AgentStatus,
    detail: Option<String>,
    models: Vec<AgentModelOption>,
    sign_in_command: Option<String>,
) -> AgentStatusView {
    AgentStatusView {
        agent,
        status,
        detail,
        models,
        sign_in_command,
        program_path: None,
        install_command: None,
    }
}

fn not_installed_detail(agent: AgentKind, program: &Path) -> String {
    if agent == AgentKind::Devin {
        return "devin was not found".to_owned();
    }
    let program = program
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| agent.as_str().to_owned());
    let lowercase = program.to_ascii_lowercase();
    let normalized = lowercase
        .strip_suffix(".cmd")
        .or_else(|| lowercase.strip_suffix(".exe"))
        .unwrap_or(&lowercase);
    if normalized == "npx" || normalized == "node" {
        "Node.js not found - install it from https://nodejs.org".to_owned()
    } else {
        format!("{program} was not found")
    }
}

fn old_node_detail(agent: AgentKind, node: &OldNode) -> String {
    format!(
        "Node.js {} is too old: the {agent} adapter needs Node.js {} or newer. crewdeck found the old one at {}. Install a newer Node.js from https://nodejs.org, put it first on your PATH, then restart crewdeck.",
        node.version,
        node.minimum_major,
        node.program.display()
    )
}

fn install_command(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Devin if cfg!(windows) => {
            Some("irm https://static.devin.ai/cli/setup.ps1 | iex")
        }
        AgentKind::Devin => Some("curl -fsSL https://cli.devin.ai/install.sh | bash"),
        _ => None,
    }
}

fn not_installed_view(agent: AgentKind, program: &Path) -> AgentStatusView {
    let mut view = status_view(
        agent,
        AgentStatus::NotInstalled,
        Some(not_installed_detail(agent, program)),
        Vec::new(),
        None,
    );
    view.install_command = install_command(agent).map(|command| command.to_owned());
    view
}

fn devin_needs_sign_in_view(agent: AgentKind) -> AgentStatusView {
    status_view(
        agent,
        AgentStatus::NeedsSignIn,
        Some(DEVIN_NOT_SIGNED_IN_DETAIL.to_owned()),
        Vec::new(),
        Some(sign_in_command(agent)),
    )
}

pub(crate) async fn check_agent(core: &Core, agent: AgentKind) -> AgentStatusView {
    let Some(profile) = core.check_profiles.get(&agent).cloned() else {
        return status_view(
            agent,
            AgentStatus::CheckFailed,
            Some(format!("no launch profile is configured for {agent}")),
            Vec::new(),
            None,
        );
    };
    let resolution = match resolve_launch(&profile).await {
        Ok(resolution) => resolution,
        Err(program) => return not_installed_view(agent, &program),
    };
    let program_path = resolution.program.to_string_lossy().into_owned();
    let mut view = check_resolved_agent(core, agent, profile, &resolution).await;
    if view.status != AgentStatus::NotInstalled {
        view.program_path = Some(program_path);
    }
    view
}

async fn check_resolved_agent(
    core: &Core,
    agent: AgentKind,
    profile: AgentProfile,
    resolution: &LaunchResolution,
) -> AgentStatusView {
    let scratch = core.check_root.join("agent-check").join(agent.as_str());
    let cwd = scratch.join("cwd");
    let state_dir = scratch.join("state");
    for dir in [&cwd, &state_dir] {
        if let Err(error) = tokio::fs::create_dir_all(dir).await {
            return status_view(
                agent,
                AgentStatus::CheckFailed,
                Some(one_line(&error.to_string())),
                Vec::new(),
                None,
            );
        }
    }
    let runtime = core.checks.runtime(profile.clone());
    let request = CheckRequest { cwd, state_dir };
    let (checked, devin_cli_signed_in) = if agent == AgentKind::Devin {
        let (auth, checked) = tokio::join!(
            devin_auth_status(&resolution.program, &resolution.path_env),
            tokio::time::timeout(AGENT_CHECK_TIMEOUT, runtime.check(request))
        );
        match auth {
            DevinAuthStatus::SignedOut => return devin_needs_sign_in_view(agent),
            DevinAuthStatus::CheckFailed => (checked, false),
            DevinAuthStatus::SignedIn => (checked, true),
        }
    } else {
        (
            tokio::time::timeout(AGENT_CHECK_TIMEOUT, runtime.check(request)).await,
            false,
        )
    };
    match checked {
        Err(_) => status_view(
            agent,
            AgentStatus::CheckFailed,
            Some("the check timed out".to_owned()),
            Vec::new(),
            None,
        ),
        Ok(Ok(report)) => {
            remember_picture_support(core, agent, report.accepts_pictures).await;
            let models = report
                .models
                .into_iter()
                .map(|model| AgentModelOption {
                    id: model.id,
                    name: model.name,
                    description: model.description,
                    resolved_model: model.resolved_model,
                })
                .collect();
            if agent == AgentKind::Devin
                && (devin_cli_signed_in || report.signed_in == SignInState::Confirmed)
            {
                status_view(agent, AgentStatus::SignedIn, None, models, None)
            } else if report.signed_in == SignInState::Unconfirmed {
                status_view(
                    agent,
                    AgentStatus::Unknown,
                    Some(UNKNOWN_SIGN_IN_DETAIL.to_owned()),
                    models,
                    None,
                )
            } else {
                status_view(agent, AgentStatus::SignedIn, None, models, None)
            }
        }
        Ok(Err(AcpError::SignInRequired { message, .. })) => {
            if agent == AgentKind::Devin && devin_cli_signed_in {
                status_view(
                    agent,
                    AgentStatus::CheckFailed,
                    Some(one_line(&message)),
                    Vec::new(),
                    None,
                )
            } else {
                status_view(
                    agent,
                    AgentStatus::NeedsSignIn,
                    Some(one_line(&message)),
                    Vec::new(),
                    Some(sign_in_command(agent)),
                )
            }
        }
        Ok(Err(AcpError::NotInstalled { program, .. })) => not_installed_view(agent, &program),
        Ok(Err(error)) => {
            let old_node = if matches!(error, AcpError::Spawn(_)) {
                find_old_node(&profile, resolution).await
            } else {
                None
            };
            let detail = old_node.map_or_else(
                || one_line(&error.to_string()),
                |node| old_node_detail(agent, &node),
            );
            status_view(
                agent,
                AgentStatus::CheckFailed,
                Some(detail),
                Vec::new(),
                None,
            )
        }
    }
}

pub(crate) async fn check_agents(core: &Core) -> Vec<AgentStatusView> {
    let (devin, claude, codex) = tokio::join!(
        check_agent(core, AgentKind::Devin),
        check_agent(core, AgentKind::Claude),
        check_agent(core, AgentKind::Codex),
    );
    vec![devin, claude, codex]
}

async fn remember_picture_support(core: &Core, agent: AgentKind, accepts: bool) {
    let known = read(&core.store, move |reader| reader.picture_support(agent)).await;
    if known.is_ok_and(|known| known == Some(accepts)) {
        return;
    }
    if let Err(error) = core
        .store
        .writer()
        .record_picture_support(agent, accepts)
        .await
    {
        eprintln!("crewdeck: picture support of {agent} could not be recorded: {error}");
    }
}

pub(crate) async fn picture_support(
    core: &Core,
    project_id: ProjectId,
) -> Result<PictureSupport, CommandError> {
    let project = read(&core.store, move |reader| reader.project(project_id))
        .await?
        .ok_or_else(|| CommandError {
            message: format!("project {project_id} not found"),
        })?;
    let (agent, location) = project.next_builder(&[], None);
    if let Some(reason) = picture_refusal(agent, location, None) {
        return Ok(PictureSupport::Refused { reason });
    }
    if read(&core.store, move |reader| reader.picture_support(agent)).await? == Some(true) {
        return Ok(PictureSupport::Accepted);
    }
    let accepts = match ask_agent(core, agent).await {
        Ok(accepts) => accepts,
        Err(reason) => {
            return Ok(PictureSupport::Unknown {
                reason: format!(
                    "crewdeck could not check whether {} accepts pictures: {reason}. If it does not, the message is not passed on without the picture, and the assistant tells you.",
                    agent.title()
                ),
            });
        }
    };
    remember_picture_support(core, agent, accepts).await;
    Ok(match picture_refusal(agent, location, Some(accepts)) {
        Some(reason) => PictureSupport::Refused { reason },
        None => PictureSupport::Accepted,
    })
}

async fn ask_agent(core: &Core, agent: AgentKind) -> Result<bool, String> {
    let profile = core
        .profiles
        .crew
        .iter()
        .find(|profile| profile.agent == agent)
        .ok_or_else(|| "it is not set up".to_owned())?;
    let scratch = core
        .check_root
        .join("agent-check")
        .join(format!("{agent}-pictures"));
    let request = CheckRequest {
        cwd: scratch.join("cwd"),
        state_dir: scratch.join("state"),
    };
    for dir in [&request.cwd, &request.state_dir] {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|error| error.to_string())?;
    }
    let runtime = core.checks.runtime(profile.clone());
    match tokio::time::timeout(PICTURE_CHECK_TIMEOUT, runtime.check(request)).await {
        Ok(Ok(report)) => Ok(report.accepts_pictures),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("the check timed out".to_owned()),
    }
}

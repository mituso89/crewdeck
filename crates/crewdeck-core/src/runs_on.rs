use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::resolve_command;
use crewdeck_git::CloneAddress;
use crewdeck_process::group_output;
use crewdeck_types::{
    AddProjectOn, AgentKind, AgentStatus, AgentStatusView, ChangeComputer, ChangedComputer,
    CommandError, ComputerId, ComputerSignIns, ComputerSystem, CoreAnswer, CoreCommand, HookId,
    LeavingProject, PlaceProject, Project, ProjectCopy, ProjectId, ProjectSource, RemoveProject,
    ScheduleId, SignInThere, SignIns,
};

use crate::agent_checks::check_agents;
use crate::requests::refused;
use crate::{Computers, Core, command_error};

const GH_SIGN_IN_WAIT: Duration = Duration::from_secs(15);
const GH_NAME: &str = "GitHub (gh)";
const OTHER_ANSWER: &str = "crewdeck there answered something else than it was asked";

impl Core {
    pub(crate) async fn place_project(&self, input: PlaceProject) -> Result<Project, CommandError> {
        let root = match input.source {
            ProjectSource::Folder { path } => PathBuf::from(path),
            ProjectSource::Clone { address, folder } => {
                let address = CloneAddress::parse(&address).map_err(refused)?;
                let folder = clone_folder(folder.as_deref(), address.name(), dirs::home_dir())?;
                self.checks
                    .unless_quit(address.clone_into(&folder))
                    .await?
                    .map_err(refused)?;
                folder
            }
        };
        let (folder_name, path) = project_folder(&root).await?;
        let name = input
            .copy
            .as_ref()
            .map_or(folder_name, |copy| copy.name.clone());
        let writer = self.store.writer();
        let placed = writer.place_project(name, path, input.copy).await;
        placed.map_err(|error| command_error(&error))
    }

    pub(crate) async fn sign_ins(&self) -> Result<SignIns, CommandError> {
        let (agents, github, code_hosts) = tokio::join!(
            self.checks.unless_quit(check_agents(self)),
            github_sign_in(),
            self.code_hosts.list(),
        );
        Ok(SignIns {
            system: this_system(),
            agents: agents?,
            github,
            code_hosts: code_hosts?,
        })
    }
}

pub(crate) async fn project_folder(path: &Path) -> Result<(String, String), CommandError> {
    let root = crewdeck_git::repo_root(path).await.map_err(refused)?;
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| refused("the repository folder must have a name"))?;
    Ok((name, root.to_string_lossy().into_owned()))
}

fn clone_folder(
    typed: Option<&str>,
    name: &str,
    home: Option<PathBuf>,
) -> Result<PathBuf, CommandError> {
    let typed = typed.map(str::trim).filter(|typed| !typed.is_empty());
    let in_home = match typed {
        None => Some(name),
        Some(typed) => typed.strip_prefix("~/"),
    };
    match (in_home, home) {
        (Some(inside), Some(home)) => Ok(home.join(inside)),
        (Some(_), None) => Err(refused(
            "the home folder was not found; write the whole path of the new folder",
        )),
        (None, _) => Ok(PathBuf::from(typed.unwrap_or_default())),
    }
}

fn this_system() -> ComputerSystem {
    match std::env::consts::OS {
        "linux" => ComputerSystem::Linux,
        "macos" => ComputerSystem::MacOs,
        "windows" => ComputerSystem::Windows,
        _ => ComputerSystem::Other,
    }
}

async fn github_sign_in() -> AgentStatus {
    let Ok(gh) = resolve_command(Path::new("gh")).await else {
        return AgentStatus::NotInstalled;
    };
    let mut command = tokio::process::Command::new(&gh.program);
    command
        .args(["auth", "status", "--hostname", "github.com"])
        .env("PATH", &gh.path_env)
        .stdin(std::process::Stdio::null());
    match tokio::time::timeout(GH_SIGN_IN_WAIT, group_output(command)).await {
        Ok(Ok(output)) if output.status.success() => AgentStatus::SignedIn,
        Ok(Ok(_)) => AgentStatus::NeedsSignIn,
        Ok(Err(_)) | Err(_) => AgentStatus::Unknown,
    }
}

struct LeftBehind {
    hooks: HashSet<HookId>,
    schedules: HashSet<ScheduleId>,
}

pub struct AllComputers {
    pub core: Arc<Core>,
    pub computers: Arc<Computers>,
}

impl AllComputers {
    async fn ask(
        &self,
        computer: Option<ComputerId>,
        command: CoreCommand,
    ) -> Result<CoreAnswer, CommandError> {
        match computer {
            None => self.core.answer(command).await,
            Some(id) => self.computers.request(id, command).await,
        }
    }

    async fn place(
        &self,
        computer: Option<ComputerId>,
        input: PlaceProject,
    ) -> Result<Project, CommandError> {
        if let ProjectSource::Clone { address, .. } = &input.source {
            CloneAddress::parse(address).map_err(refused)?;
        }
        match self
            .ask(computer, CoreCommand::PlaceProject(Box::new(input)))
            .await?
        {
            CoreAnswer::Project(project) => Ok(project),
            _ => Err(refused(OTHER_ANSWER)),
        }
    }

    pub async fn add_project(&self, input: AddProjectOn) -> Result<Project, CommandError> {
        let place = PlaceProject {
            source: input.source,
            copy: None,
        };
        self.place(input.computer_id, place).await
    }

    pub async fn change_computer(
        &self,
        input: ChangeComputer,
    ) -> Result<ChangedComputer, CommandError> {
        let ChangeComputer {
            project_id,
            from,
            to,
            source,
        } = input;
        if from == to {
            return Err(refused("the project runs on that computer already"));
        }
        if let Some(from) = from {
            let waiting = self.computers.messages_for(from, project_id).await?;
            if waiting > 0 {
                return Err(refused(format!(
                    "{} for this project; let them arrive or cancel them first",
                    counted(waiting, "message still waits", "messages still wait")
                )));
            }
        }
        let leaving = self.leaving(from, project_id).await?;
        if leaving.open_tasks > 0 {
            return Err(refused(format!(
                "this project still has {}; finish, cancel or move them first",
                counted(leaving.open_tasks as usize, "open task", "open tasks")
            )));
        }
        let left_behind = self.left_behind(from, project_id).await?;
        let place = PlaceProject {
            source,
            copy: Some(leaving.copy.clone()),
        };
        let project = self.place(to, place).await?;
        if let Some(reason) = self
            .why_it_stays(from, project_id, leaving.copy, left_behind)
            .await
        {
            return Ok(ChangedComputer::OnBoth { project, reason });
        }
        let remove = CoreCommand::RemoveProject(RemoveProject { project_id });
        Ok(match self.ask(from, remove).await {
            Ok(_) => ChangedComputer::Changed { project },
            Err(error) => ChangedComputer::OnBoth {
                project,
                reason: error.message,
            },
        })
    }

    async fn leaving(
        &self,
        from: Option<ComputerId>,
        project_id: ProjectId,
    ) -> Result<LeavingProject, CommandError> {
        match self
            .ask(from, CoreCommand::LeavingProject { project_id })
            .await?
        {
            CoreAnswer::LeavingProject(leaving) => Ok(leaving),
            _ => Err(refused(OTHER_ANSWER)),
        }
    }

    async fn left_behind(
        &self,
        from: Option<ComputerId>,
        project_id: ProjectId,
    ) -> Result<LeftBehind, CommandError> {
        let CoreAnswer::Hooks(hooks) = self.ask(from, CoreCommand::Hooks).await? else {
            return Err(refused(OTHER_ANSWER));
        };
        let CoreAnswer::Schedules(schedules) = self.ask(from, CoreCommand::Schedules).await? else {
            return Err(refused(OTHER_ANSWER));
        };
        Ok(LeftBehind {
            hooks: hooks
                .into_iter()
                .filter(|hook| hook.project_id == Some(project_id))
                .map(|hook| hook.id)
                .collect(),
            schedules: schedules
                .into_iter()
                .filter(|schedule| schedule.project_id == project_id)
                .map(|schedule| schedule.id)
                .collect(),
        })
    }

    async fn why_it_stays(
        &self,
        from: Option<ComputerId>,
        project_id: ProjectId,
        sent: ProjectCopy,
        left_behind: LeftBehind,
    ) -> Option<String> {
        let not_checked = |what: &str, error: &CommandError| {
            format!(
                "crewdeck could not check whether {what}. Look there first. {}",
                error.message
            )
        };
        let mut reasons = Vec::new();
        match self.leaving(from, project_id).await {
            Ok(now) => {
                reasons.extend(in_words(changed_copy(sent, now.copy)).map(|parts| {
                    format!(
                        "Its {parts} changed there in the meantime, and the new copy does not have these changes. Make them on the new computer too."
                    )
                }));
            }
            Err(error) => {
                reasons.push(not_checked(
                    "its settings changed there in the meantime",
                    &error,
                ));
            }
        }
        match self.left_behind(from, project_id).await {
            Ok(now) => {
                reasons.extend(in_words(changed_left_behind(&left_behind, &now)).map(|parts| {
                    format!(
                        "Its {parts} were added or removed there in the meantime. They do not go along; make them again on the new computer."
                    )
                }));
            }
            Err(error) => {
                reasons.push(not_checked(
                    "its hooks or schedules were added or removed there in the meantime",
                    &error,
                ));
            }
        }
        let messages = match from {
            None => None,
            Some(from) => match self.computers.messages_for(from, project_id).await {
                Ok(0) => None,
                Ok(waiting) => Some(format!(
                    "{} for it there. Let them arrive, or cancel them and write them again for the new computer.",
                    counted(waiting, "message still waits", "messages still wait")
                )),
                Err(error) => Some(not_checked("messages wait for it there", &error)),
            },
        };
        reasons.extend(messages);
        (!reasons.is_empty()).then(|| reasons.join(" "))
    }

    pub async fn sign_ins(&self, id: ComputerId) -> Result<ComputerSignIns, CommandError> {
        let address = self.computers.address(id)?;
        match self.ask(Some(id), CoreCommand::SignIns).await? {
            CoreAnswer::SignIns(sign_ins) => Ok(sign_ins_there(&address, sign_ins)),
            _ => Err(refused(OTHER_ANSWER)),
        }
    }
}

fn changed_left_behind(first: &LeftBehind, now: &LeftBehind) -> Vec<&'static str> {
    let mut changed = Vec::new();
    if first.hooks != now.hooks {
        changed.push("hooks");
    }
    if first.schedules != now.schedules {
        changed.push("schedules");
    }
    changed
}

fn changed_copy(mut sent: ProjectCopy, mut now: ProjectCopy) -> Vec<&'static str> {
    for copy in [&mut sent, &mut now] {
        copy.remembered_commands.sort();
        copy.directions.sort();
    }
    let mut changed = Vec::new();
    if sent.second_target != now.second_target {
        changed.push("second target");
    }
    if sent.tickets != now.tickets {
        changed.push("ticket settings");
    }
    if sent.checks != now.checks {
        changed.push("required checks");
    }
    if sent.remembered_commands != now.remembered_commands {
        changed.push("remembered commands");
    }
    if sent.directions != now.directions {
        changed.push("directions");
    }
    let others = ProjectCopy {
        second_target: sent.second_target.clone(),
        tickets: sent.tickets.clone(),
        checks: sent.checks.clone(),
        remembered_commands: sent.remembered_commands.clone(),
        directions: sent.directions.clone(),
        ..now
    };
    if sent != others {
        changed.insert(0, "settings");
    }
    changed
}

fn in_words(mut parts: Vec<&str>) -> Option<String> {
    let last = parts.pop()?;
    Some(if parts.is_empty() {
        last.to_owned()
    } else {
        format!("{} and {last}", parts.join(", "))
    })
}

fn counted(count: usize, one: &str, more: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { more })
}

fn sign_ins_there(address: &str, sign_ins: SignIns) -> ComputerSignIns {
    let SignIns {
        system,
        agents,
        github,
        code_hosts,
    } = sign_ins;
    let needs_help = |status| matches!(status, AgentStatus::NeedsSignIn | AgentStatus::Unknown);
    let mut shown = agents
        .into_iter()
        .map(
            |AgentStatusView {
                 agent,
                 status,
                 detail,
                 ..
             }| {
                let on_its_own_screen =
                    agent == AgentKind::Claude && system == ComputerSystem::MacOs;
                let command = sign_in_over_ssh(agent);
                SignInThere {
                    name: agent.title().to_owned(),
                    status,
                    detail,
                    command: needs_help(status).then(|| {
                        if on_its_own_screen {
                            command.to_owned()
                        } else {
                            command_there(address, command)
                        }
                    }),
                    on_its_own_screen: on_its_own_screen && needs_help(status),
                }
            },
        )
        .collect::<Vec<_>>();
    shown.push(SignInThere {
        name: GH_NAME.to_owned(),
        status: github,
        detail: None,
        command: needs_help(github).then(|| command_there(address, "gh auth login")),
        on_its_own_screen: false,
    });
    ComputerSignIns {
        sign_ins: shown,
        code_hosts,
    }
}

fn sign_in_over_ssh(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Devin => "devin auth login --force-manual-token-flow",
        AgentKind::Claude => "claude auth login",
        AgentKind::Codex => "codex login --device-auth",
    }
}

#[must_use]
pub fn command_there(address: &str, command: &str) -> String {
    format!(
        "ssh -t {} exec '$SHELL' -lic \"'{command}'\"",
        shell_words::quote(address)
    )
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use crewdeck_types::{AgentKind, AgentStatus, AgentStatusView, ComputerSystem, SignIns};

    use super::{clone_folder, sign_ins_there};

    fn agent(agent: AgentKind, status: AgentStatus) -> AgentStatusView {
        AgentStatusView {
            agent,
            status,
            detail: None,
            models: Vec::new(),
            sign_in_command: None,
            program_path: None,
            install_command: None,
        }
    }

    #[test]
    fn a_clone_goes_to_the_home_folder_unless_another_one_is_typed() {
        let home = Path::new("/home/me");
        let folder = |typed| clone_folder(typed, "demo", Some(home.to_owned())).unwrap();
        for typed in [None, Some(""), Some("  ")] {
            assert_eq!(folder(typed), home.join("demo"));
        }
        assert_eq!(folder(Some("~/work/shop")), home.join("work/shop"));
        assert_eq!(folder(Some(" /srv/shop ")), PathBuf::from("/srv/shop"));
        clone_folder(None, "demo", None).unwrap_err();
    }

    #[test]
    fn a_missing_sign_in_shows_the_command_for_that_computer() {
        let there = |system| {
            sign_ins_there(
                "mac-mini",
                SignIns {
                    system,
                    agents: vec![
                        agent(AgentKind::Devin, AgentStatus::SignedIn),
                        agent(AgentKind::Claude, AgentStatus::NeedsSignIn),
                        agent(AgentKind::Codex, AgentStatus::NotInstalled),
                    ],
                    github: AgentStatus::NeedsSignIn,
                    code_hosts: Vec::new(),
                },
            )
            .sign_ins
        };
        let commands = |system| {
            there(system)
                .into_iter()
                .map(|sign_in| (sign_in.command, sign_in.on_its_own_screen))
                .collect::<Vec<_>>()
        };
        let over_ssh = |command: &str| {
            Some(format!(
                "ssh -t mac-mini exec '$SHELL' -lic \"'{command}'\""
            ))
        };
        assert_eq!(
            commands(ComputerSystem::Linux),
            [
                (None, false),
                (over_ssh("claude auth login"), false),
                (None, false),
                (over_ssh("gh auth login"), false),
            ]
        );
        assert_eq!(
            commands(ComputerSystem::MacOs)[1],
            (Some("claude auth login".to_owned()), true)
        );
    }
}

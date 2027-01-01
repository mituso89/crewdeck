use std::time::Duration;

use crewdeck_types::{UpdateBlock, UpdateStep, UpdateThere, UpdateView, UpdatedComputer};

use super::link::Link;
use super::problem::{LinkProblem, ProblemKind, plain};
use super::ssh::SshSetup;
use super::wire::{
    CliInstall, CliPackage, LINK_VERSION, LinkAsk, LinkHello, LinkRefusal, LinkResult,
};

const ANSWER_WAIT: Duration = Duration::from_secs(45);
const LOOK_EVERY: Duration = Duration::from_secs(1);
const UPDATE_WAIT: Duration = Duration::from_mins(30);
const DOWNLOADS: &str = "https://github.com/mituso89/crewdeck/releases/download";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const START_AGAIN: &str = "If it is updated already, start it again there.";

enum NoAnswer {
    Refused(LinkProblem),
    Failed(LinkProblem),
}

type Updater = (Option<UpdateView>, Option<CliInstall>);

async fn ask(link: &Link, start: bool) -> Result<Updater, NoAnswer> {
    match link
        .ask_within(LinkAsk::Update { start }, ANSWER_WAIT)
        .await
    {
        Ok(LinkResult::Update { app, cli }) => Ok((app, cli)),
        Ok(LinkResult::Refused { reason, message }) => {
            let refusal = LinkProblem::of_refusal(link.address(), reason, &message);
            Err(match reason {
                LinkRefusal::Failed => NoAnswer::Failed(refusal),
                _ => NoAnswer::Refused(refusal),
            })
        }
        Ok(_) => Err(NoAnswer::Failed(LinkProblem::broken(link.address()))),
        Err(problem) => Err(NoAnswer::Failed(problem)),
    }
}

pub(super) async fn with_way_to_update(
    link: &Link,
    hello: &LinkHello,
    problem: LinkProblem,
) -> LinkProblem {
    if hello.crewdeck_link > LINK_VERSION {
        return problem;
    }
    match ask(link, false).await {
        Ok((Some(app), _)) if app.block.is_none() => LinkProblem {
            update: Some(UpdateThere::Button),
            ..problem
        },
        Ok((app, cli)) => by_command(problem, app.as_ref(), cli),
        Err(NoAnswer::Refused(refusal)) => problem.and(&refusal.message),
        Err(NoAnswer::Failed(_)) => problem.and(START_AGAIN),
    }
}

pub(super) async fn update_there(setup: &SshSetup, address: &str) -> UpdatedComputer {
    tokio::time::timeout(UPDATE_WAIT, update(setup, address))
        .await
        .unwrap_or_else(|_| {
            Err(LinkProblem::new(
                ProblemKind::Versions,
                format!("crewdeck on {address} did not finish its update in time."),
            ))
        })
        .unwrap_or_else(|problem| UpdatedComputer::NotUpdated {
            problem: problem.shown(address),
        })
}

async fn update(setup: &SshSetup, address: &str) -> Result<UpdatedComputer, LinkProblem> {
    let (link, hello) = Link::reach(setup, address).await?;
    let Some(problem) = LinkProblem::of_versions(address, &hello) else {
        return Ok(UpdatedComputer::Fits);
    };
    if hello.crewdeck_link > LINK_VERSION {
        return Err(problem);
    }
    let mut start = true;
    let mut coming = None;
    loop {
        let (app, cli) = match (ask(&link, start).await, coming.take()) {
            (Ok(updater), version) => {
                coming = version;
                updater
            }
            (Err(_), Some(version)) => return Ok(UpdatedComputer::Restarts { version }),
            (Err(NoAnswer::Refused(refusal)), None) => return Err(problem.and(&refusal.message)),
            (Err(NoAnswer::Failed(failure)), None) => return Err(problem.and(&failure.message)),
        };
        start = false;
        let step = match app {
            Some(app) if app.block.is_none() => app.step,
            app => return Err(by_command(problem, app.as_ref(), cli)),
        };
        match step {
            UpdateStep::Downloading { version, .. } | UpdateStep::Installing { version } => {
                coming = Some(plain(&version));
            }
            UpdateStep::Idle => {
                if let Some(version) = coming {
                    return Ok(UpdatedComputer::Restarts { version });
                }
            }
            UpdateStep::Checking | UpdateStep::Available { .. } => {}
            UpdateStep::UpToDate => return Err(no_newer_release(problem, cli)),
            UpdateStep::Failed { message } => {
                return Err(LinkProblem {
                    message: format!("crewdeck on {address} was not updated. {}", plain(&message)),
                    update: Some(UpdateThere::Button),
                    ..problem
                });
            }
        }
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

fn by_command(
    problem: LinkProblem,
    app: Option<&UpdateView>,
    cli: Option<CliInstall>,
) -> LinkProblem {
    let found = match app {
        None => cli.and_then(|cli| Some((command(cli)?, !cli.runs_as_service))),
        Some(app) if app.block == Some(UpdateBlock::DebianPackage) => {
            let package = CliInstall {
                package: CliPackage::Debian,
                needs_admin: true,
                runs_as_service: false,
            };
            command(package).map(|command| (command, true))
        }
        Some(_) => None,
    };
    with_command(problem, found)
}

fn no_newer_release(problem: LinkProblem, cli: Option<CliInstall>) -> LinkProblem {
    let separate =
        cli.filter(|cli| matches!(cli.package, CliPackage::LinuxX64 | CliPackage::LinuxArm64));
    let problem = problem.and("The crewdeck app there found no newer release.");
    match separate.and_then(command) {
        Some(command) => with_command(
            problem.and("Its crewdeck-cli is a file of its own, so update that one."),
            Some((command, false)),
        ),
        None => with_command(problem, None),
    }
}

fn with_command(problem: LinkProblem, found: Option<(String, bool)>) -> LinkProblem {
    match found {
        Some((command, start_again)) => LinkProblem {
            update: Some(UpdateThere::Command {
                command,
                start_again,
            }),
            ..problem
        },
        None => problem.and(&format!(
            "Install crewdeck {VERSION} there from github.com/mituso89/crewdeck/releases, then start it again."
        )),
    }
}

fn command(cli: CliInstall) -> Option<String> {
    let sudo = if cli.needs_admin { "sudo " } else { "" };
    let (file, install, program) = match cli.package {
        CliPackage::Debian => {
            let file = format!("crewdeck_{VERSION}_amd64.deb");
            let install = format!("sudo apt install ./{file}");
            (file, install, "crewdeck-cli".to_owned())
        }
        CliPackage::LinuxX64 | CliPackage::LinuxArm64 => {
            let arch = if cli.package == CliPackage::LinuxX64 {
                "x64"
            } else {
                "arm64"
            };
            let folder = format!("crewdeck-cli_{VERSION}_linux_{arch}");
            let file = format!("{folder}.tar.gz");
            let install = format!(
                "tar -xzf {file} && {sudo}install {folder}/crewdeck-cli \"$(command -v crewdeck-cli)\""
            );
            (file, install, "crewdeck-cli".to_owned())
        }
        CliPackage::MacApp | CliPackage::MacAppAtHome => {
            let app = if cli.package == CliPackage::MacApp {
                "/Applications/crewdeck.app"
            } else {
                "~/Applications/crewdeck.app"
            };
            let file = format!("crewdeck_{VERSION}_universal.app.tar.gz");
            let install = format!(
                "tar -xzf {file} && {sudo}mv {app} old-crewdeck.app && {sudo}mv crewdeck.app {app}"
            );
            (file, install, format!("{app}/Contents/MacOS/crewdeck-cli"))
        }
        CliPackage::Other => return None,
    };
    let restart = if cli.runs_as_service {
        format!(" && {program} service off && {program} service on")
    } else {
        String::new()
    };
    Some(format!(
        "cd \"$(mktemp -d)\" && curl -fLO {DOWNLOADS}/v{VERSION}/{file} && {install}{restart}"
    ))
}

#[cfg(test)]
mod tests {
    use super::{CliInstall, CliPackage, VERSION, command};

    fn command_for(package: CliPackage, needs_admin: bool, runs_as_service: bool) -> String {
        let install = CliInstall {
            package,
            needs_admin,
            runs_as_service,
        };
        command(install).unwrap().replace(VERSION, "1.2.3")
    }

    #[test]
    fn the_command_fits_how_crewdeck_was_installed_there() {
        let from = "cd \"$(mktemp -d)\" && curl -fLO https://github.com/mituso89/crewdeck/releases/download/v1.2.3";
        for (package, needs_admin, runs_as_service, expected) in [
            (
                CliPackage::LinuxX64,
                true,
                true,
                "crewdeck-cli_1.2.3_linux_x64.tar.gz && tar -xzf crewdeck-cli_1.2.3_linux_x64.tar.gz && sudo install crewdeck-cli_1.2.3_linux_x64/crewdeck-cli \"$(command -v crewdeck-cli)\" && crewdeck-cli service off && crewdeck-cli service on",
            ),
            (
                CliPackage::LinuxArm64,
                false,
                false,
                "crewdeck-cli_1.2.3_linux_arm64.tar.gz && tar -xzf crewdeck-cli_1.2.3_linux_arm64.tar.gz && install crewdeck-cli_1.2.3_linux_arm64/crewdeck-cli \"$(command -v crewdeck-cli)\"",
            ),
            (
                CliPackage::Debian,
                true,
                true,
                "crewdeck_1.2.3_amd64.deb && sudo apt install ./crewdeck_1.2.3_amd64.deb && crewdeck-cli service off && crewdeck-cli service on",
            ),
            (
                CliPackage::MacApp,
                false,
                true,
                "crewdeck_1.2.3_universal.app.tar.gz && tar -xzf crewdeck_1.2.3_universal.app.tar.gz && mv /Applications/crewdeck.app old-crewdeck.app && mv crewdeck.app /Applications/crewdeck.app && /Applications/crewdeck.app/Contents/MacOS/crewdeck-cli service off && /Applications/crewdeck.app/Contents/MacOS/crewdeck-cli service on",
            ),
            (
                CliPackage::MacAppAtHome,
                false,
                false,
                "crewdeck_1.2.3_universal.app.tar.gz && tar -xzf crewdeck_1.2.3_universal.app.tar.gz && mv ~/Applications/crewdeck.app old-crewdeck.app && mv crewdeck.app ~/Applications/crewdeck.app",
            ),
        ] {
            assert_eq!(
                command_for(package, needs_admin, runs_as_service),
                format!("{from}/{expected}")
            );
        }
    }

    #[test]
    fn an_install_of_another_kind_gets_no_command() {
        let other = CliInstall {
            package: CliPackage::Other,
            needs_admin: false,
            runs_as_service: false,
        };
        assert_eq!(command(other), None);
    }
}

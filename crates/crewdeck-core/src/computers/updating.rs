use std::time::Duration;

use crewdeck_types::{UpdateBlock, UpdateStep, UpdateThere, UpdateView, UpdatedComputer};

use super::link::Link;
use super::problem::{LinkProblem, ProblemKind, plain};
use super::ssh::SshSetup;
use super::wire::{CliInstall, CliPackage, LinkAsk, LinkRefusal, LinkResult, Outdated};

const ANSWER_WAIT: Duration = Duration::from_secs(45);
const LOOK_EVERY: Duration = Duration::from_secs(1);
pub(super) const UPDATE_WAIT: Duration = Duration::from_mins(30);
const DOWNLOADS: &str = "https://github.com/mituso89/crewdeck/releases/download";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const START_AGAIN: &str = "If it is updated already, start it again there.";

struct NoAnswer {
    refusal: Option<LinkRefusal>,
    problem: LinkProblem,
}

impl From<LinkProblem> for NoAnswer {
    fn from(problem: LinkProblem) -> Self {
        Self {
            refusal: None,
            problem,
        }
    }
}

type Updater = (Option<UpdateView>, Option<CliInstall>);

async fn ask(link: &Link, start: bool) -> Result<Updater, NoAnswer> {
    match link
        .ask_within(LinkAsk::Update { start }, ANSWER_WAIT)
        .await?
    {
        LinkResult::Update { app, cli } => Ok((app, cli)),
        LinkResult::Refused { reason, message } => Err(NoAnswer {
            refusal: Some(reason),
            problem: LinkProblem::of_refusal(link.address(), reason, &message),
        }),
        _ => Err(LinkProblem::broken(link.address()).into()),
    }
}

pub(super) async fn version_problem(link: &Link, outdated: &Outdated<'_>) -> LinkProblem {
    let problem = LinkProblem::of_versions(link.address(), outdated);
    if matches!(outdated, Outdated::ThisComputer { .. }) {
        return problem;
    }
    match ask(link, false).await {
        Ok((_, cli)) if matches!(outdated, Outdated::OnlyItsCli(_)) => {
            let program = cli.map(|cli| CliInstall {
                runs_as_service: false,
                ..cli
            });
            with_command(
                problem,
                program.and_then(command).map(|command| (command, false)),
            )
        }
        Ok((Some(app), _)) if app.block.is_none() => LinkProblem {
            update: Some(UpdateThere::Button),
            ..problem
        },
        Ok((app, cli)) => by_command(problem, app.as_ref(), cli),
        Err(no_answer) => match no_answer.refusal {
            None | Some(LinkRefusal::Failed) => LinkProblem {
                kind: ProblemKind::Refused,
                ..problem.and(START_AGAIN)
            },
            Some(_) => LinkProblem {
                kind: no_answer.problem.kind,
                ..problem.and(&no_answer.problem.message)
            },
        },
    }
}

pub(super) async fn update_there(
    setup: &SshSetup,
    address: &str,
    wait: Duration,
) -> UpdatedComputer {
    tokio::time::timeout(wait, update(setup, address))
        .await
        .unwrap_or_else(|_| {
            Err(LinkProblem {
                update: Some(UpdateThere::Button),
                ..LinkProblem::new(
                    ProblemKind::Versions,
                    format!("crewdeck on {address} did not finish its update in time."),
                )
            })
        })
        .unwrap_or_else(|problem| UpdatedComputer::NotUpdated {
            problem: problem.shown(address),
        })
}

async fn update(setup: &SshSetup, address: &str) -> Result<UpdatedComputer, LinkProblem> {
    let (link, hello) = Link::reach(setup, address)
        .await
        .map_err(|problem| LinkProblem {
            update: matches!(problem.kind, ProblemKind::Unreachable | ProblemKind::Lost)
                .then_some(UpdateThere::Button),
            ..problem
        })?;
    let Some(outdated) = hello.outdated() else {
        return Ok(UpdatedComputer::Fits);
    };
    if !matches!(outdated, Outdated::OtherComputer(_)) {
        return Err(version_problem(&link, &outdated).await);
    }
    let problem = LinkProblem::of_versions(address, &outdated);
    let mut start = true;
    let mut coming = None;
    let mut installing = false;
    loop {
        let (app, cli) = match ask(&link, start).await {
            Ok(updater) => updater,
            Err(no_answer) => {
                let closed = match no_answer.refusal {
                    Some(LinkRefusal::TurnedOff | LinkRefusal::OffByPolicy) => false,
                    Some(_) => true,
                    None => installing,
                };
                if let Some(version) = coming.filter(|_| closed) {
                    return Ok(UpdatedComputer::Restarts { version });
                }
                let not_updated = if no_answer.refusal.is_none() && !start {
                    LinkProblem::lost(address).and("The update may still go on there.")
                } else {
                    problem.and(&no_answer.problem.message)
                };
                return Err(LinkProblem {
                    update: matches!(no_answer.refusal, None | Some(LinkRefusal::Failed))
                        .then_some(UpdateThere::Button),
                    ..not_updated
                });
            }
        };
        start = false;
        let step = match app {
            Some(app) if app.block.is_none() => app.step,
            app => return Err(by_command(problem, app.as_ref(), cli)),
        };
        installing = matches!(step, UpdateStep::Installing { .. });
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
            UpdateStep::UpToDate => {
                let problem = problem.and("The crewdeck app there found no newer release.");
                return Err(with_command(problem, None));
            }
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
                "tar -xzf {file} && {sudo}install {folder}/crewdeck-cli \"$(readlink -f \"$(command -v crewdeck-cli)\")\""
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
    #[cfg(unix)]
    use super::{Duration, SshSetup, UpdateThere, UpdatedComputer, update_there};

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
                "crewdeck-cli_1.2.3_linux_x64.tar.gz && tar -xzf crewdeck-cli_1.2.3_linux_x64.tar.gz && sudo install crewdeck-cli_1.2.3_linux_x64/crewdeck-cli \"$(readlink -f \"$(command -v crewdeck-cli)\")\" && crewdeck-cli service off && crewdeck-cli service on",
            ),
            (
                CliPackage::LinuxArm64,
                false,
                false,
                "crewdeck-cli_1.2.3_linux_arm64.tar.gz && tar -xzf crewdeck-cli_1.2.3_linux_arm64.tar.gz && install crewdeck-cli_1.2.3_linux_arm64/crewdeck-cli \"$(readlink -f \"$(command -v crewdeck-cli)\")\"",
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

    #[cfg(unix)]
    #[tokio::test]
    async fn an_update_that_takes_too_long_can_be_pressed_again() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("ssh");
        std::fs::write(&program, "#!/bin/sh\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755)).unwrap();
        let setup = SshSetup {
            program,
            user_config: None,
            system_config: None,
            folder: dir.path().join("computers"),
            remote_access: crate::RemoteAccess::only_from(dir.path().join("policy.json")),
        };
        let updated = update_there(&setup, "mac-mini", Duration::from_millis(50)).await;
        let UpdatedComputer::NotUpdated { problem } = updated else {
            panic!("{updated:?}");
        };
        assert_eq!(
            problem.message,
            "crewdeck on mac-mini did not finish its update in time."
        );
        assert_eq!(problem.update, Some(UpdateThere::Button));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_command_replaces_the_file_that_a_link_on_the_path_leads_to() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for folder in ["on-path", "unpacked", "tools"] {
            std::fs::create_dir(at(folder)).unwrap();
        }
        let program = |name: &str, text: &str| {
            std::fs::write(at(name), text).unwrap();
            std::fs::set_permissions(at(name), PermissionsExt::from_mode(0o755)).unwrap();
        };
        program("unpacked/crewdeck-cli", "old");
        symlink(at("unpacked/crewdeck-cli"), at("on-path/crewdeck-cli")).unwrap();
        program(
            "tools/curl",
            "#!/bin/sh\nfile=${2##*/}\nfolder=${file%.tar.gz}\nmkdir \"$folder\"\nprintf new > \"$folder/crewdeck-cli\"\ntar -czf \"$file\" \"$folder\"\n",
        );

        let ran = std::process::Command::new("sh")
            .args(["-c", &command_for(CliPackage::LinuxX64, false, false)])
            .env("TMPDIR", dir.path())
            .env(
                "PATH",
                format!(
                    "{}:{}:/usr/bin:/bin",
                    at("on-path").display(),
                    at("tools").display()
                ),
            )
            .output()
            .unwrap();

        assert!(ran.status.success(), "{ran:?}");
        assert!(at("on-path/crewdeck-cli").is_symlink());
        assert_eq!(
            std::fs::read_to_string(at("unpacked/crewdeck-cli")).unwrap(),
            "new"
        );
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

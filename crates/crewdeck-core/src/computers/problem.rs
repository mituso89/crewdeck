use crewdeck_types::{CommandError, ComputerProblem, UpdateThere};

use super::ssh::terminal_command;
use super::wire::{LinkRefusal, Outdated};
use crate::door::HOW_TO_LET_COMPUTERS_IN;

const OTHER_SIDE_MAX_CHARS: usize = 300;
const TOO_OLD_EXIT: i32 = 2;
const LOST_ON_THE_WAY: &str = "UNKNOWN port 65535";
const THEN_TRY_AGAIN: &str = " Then try again here.";

fn then_the_cli_of(address: &str) -> String {
    format!(" Then crewdeck shows here how to update crewdeck-cli on {address}.")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProblemKind {
    NoSsh,
    UnknownHostKey,
    ChangedHostKey,
    SignInRefused,
    Unreachable,
    NoCli,
    Versions,
    Refused,
    OffByPolicy,
    TurnedAway,
    Lost,
}

impl ProblemKind {
    fn may_hide_a_running_crewdeck(self) -> bool {
        matches!(self, Self::Versions | Self::TurnedAway | Self::OffByPolicy)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkProblem {
    pub kind: ProblemKind,
    pub message: String,
    pub update: Option<UpdateThere>,
}

impl LinkProblem {
    pub fn new(kind: ProblemKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            update: None,
        }
    }

    pub fn and(self, words: &str) -> Self {
        Self {
            message: format!("{} {words}", self.message),
            ..self
        }
    }

    pub fn trying_again_helps(&self) -> bool {
        !matches!(
            self.kind,
            ProblemKind::NoSsh
                | ProblemKind::UnknownHostKey
                | ProblemKind::ChangedHostKey
                | ProblemKind::SignInRefused
                | ProblemKind::OffByPolicy
        )
    }

    pub fn shown(&self, address: &str) -> ComputerProblem {
        let command = matches!(
            self.kind,
            ProblemKind::UnknownHostKey | ProblemKind::ChangedHostKey | ProblemKind::SignInRefused
        )
        .then(|| terminal_command(address));
        ComputerProblem {
            message: self.message.clone(),
            command,
            update: self.update.clone(),
            versions_differ: self.kind == ProblemKind::Versions,
            still_runs: self.kind.may_hide_a_running_crewdeck(),
        }
    }

    pub fn in_words_alone(&self, address: &str) -> String {
        let shown = self.shown(address);
        let words = [THEN_TRY_AGAIN, &then_the_cli_of(address)]
            .into_iter()
            .find_map(|only_on_its_row| shown.message.strip_suffix(only_on_its_row))
            .unwrap_or(&shown.message);
        match shown.command {
            Some(command) => format!("{words} The command is: {command}"),
            None => words.to_owned(),
        }
    }

    pub fn of_ended_ssh(address: &str, exit: Option<i32>, errors: &str) -> Self {
        match exit {
            Some(255) | None => {
                let says = |text: &str| errors.contains(text);
                if says("REMOTE HOST IDENTIFICATION HAS CHANGED")
                    || says("has changed and you have requested")
                {
                    return Self::new(
                        ProblemKind::ChangedHostKey,
                        format!(
                            "The host key of {address}, or of a computer on the way to it, is not the one this computer knows, so crewdeck did not connect. The computer may have been set up again, or someone may be in between. Run the command below in a terminal to see the details. Remove the old key only when you know why it changed."
                        ),
                    );
                }
                if says("Host key verification failed") || says("host key is known for") {
                    return Self::new(
                        ProblemKind::UnknownHostKey,
                        format!(
                            "This computer does not know the host key of {address}, or of a computer on the way to it. crewdeck never accepts one for you. Run the command below in a terminal, compare the fingerprint, and answer yes only if it is right.{THEN_TRY_AGAIN}"
                        ),
                    );
                }
                if says("Permission denied") || says("Too many authentication failures") {
                    return Self::new(
                        ProblemKind::SignInRefused,
                        format!(
                            "{address} refused the sign-in. crewdeck never asks for a password. Run the command below in a terminal: it must sign in without a question. If it asks for a password, add your key there with ssh-copy-id. If it asks for the passphrase of your key, load the key with ssh-add. If it says that there were too many authentication failures, name the one key for it in your SSH settings with IdentityFile and IdentitiesOnly yes.{THEN_TRY_AGAIN}"
                        ),
                    );
                }
                let why = last_line(errors).map_or_else(
                    || "The connection ended.".to_owned(),
                    |line| format!("ssh says: {line}"),
                );
                Self::new(
                    ProblemKind::Unreachable,
                    format!("{address} cannot be reached. {why}"),
                )
            }
            Some(TOO_OLD_EXIT) => Self::new(
                ProblemKind::Versions,
                format!(
                    "crewdeck on {address} is too old to answer other computers. Update it there."
                ),
            ),
            Some(_) => {
                let why =
                    last_line(errors).map_or_else(String::new, |line| format!(" It says: {line}"));
                Self::new(
                    ProblemKind::NoCli,
                    format!(
                        "The sign-in to {address} works, but crewdeck-cli could not be started there.{why}"
                    ),
                )
            }
        }
    }

    pub fn no_cli(address: &str) -> Self {
        Self::new(
            ProblemKind::NoCli,
            format!(
                "The sign-in to {address} works, but crewdeck-cli was not found there. Install crewdeck there, or put crewdeck-cli on the PATH."
            ),
        )
    }

    pub fn too_slow(address: &str) -> Self {
        Self::new(
            ProblemKind::Unreachable,
            format!("{address} did not answer in time."),
        )
    }

    pub fn not_sent(address: &str, error: &serde_json::Error) -> Self {
        Self::new(
            ProblemKind::Lost,
            format!("The question to {address} could not be written: {error}"),
        )
    }

    pub fn too_large(address: &str) -> Self {
        Self::new(
            ProblemKind::Refused,
            format!("This is too large to send to {address}. Nothing was sent."),
        )
    }

    pub fn off_by_policy(address: &str, why: &CommandError) -> Self {
        Self::new(
            ProblemKind::OffByPolicy,
            format!("crewdeck does not connect to {address}: {}.", why.message),
        )
    }

    pub fn lost(address: &str) -> Self {
        Self::new(
            ProblemKind::Lost,
            format!("The connection to {address} was lost."),
        )
    }

    pub fn broken(address: &str) -> Self {
        Self::new(
            ProblemKind::Lost,
            format!(
                "{address} sent something crewdeck did not ask for, so crewdeck closed the connection."
            ),
        )
    }

    pub(super) fn of_versions(address: &str, outdated: &Outdated) -> Self {
        let there = format!("on {address}.");
        let (theirs, program, place) = match *outdated {
            Outdated::ThisComputer {
                newer,
                then_the_cli,
            } => {
                let then = if then_the_cli {
                    then_the_cli_of(address)
                } else {
                    String::new()
                };
                let here = format!("on this computer, under Settings > General.{then}");
                (newer, "crewdeck", here)
            }
            Outdated::OtherComputer(running) => (running, "crewdeck", there),
            Outdated::OnlyItsCli(cli) => (cli, "crewdeck-cli", there),
        };
        let theirs = match plain(&theirs.version) {
            version if version.is_empty() => format!("An older {program}"),
            version => format!("{program} {version}"),
        };
        let ours = env!("CARGO_PKG_VERSION");
        Self::new(
            ProblemKind::Versions,
            format!(
                "{theirs} on {address} and crewdeck {ours} here cannot talk to each other. Update {program} {place}"
            ),
        )
    }

    pub fn of_refusal(address: &str, reason: LinkRefusal, message: &str) -> Self {
        let text = match reason {
            LinkRefusal::NotRunning => format!(
                "crewdeck is not running on {address}. Start it there with crewdeck-cli run, in a terminal on that computer."
            ),
            LinkRefusal::CannotAnswerOthers => format!(
                "The crewdeck app is open on {address}, but it does not let other computers in; on that computer, turn on Let my other computers in under Settings > Computers."
            ),
            LinkRefusal::TurnedOff => format!(
                "crewdeck on {address} does not let other computers in; {HOW_TO_LET_COMPUTERS_IN}."
            ),
            LinkRefusal::OffByPolicy => format!(
                "crewdeck on {address} lets no other computer in. It says: {}.",
                plain(message)
            ),
            LinkRefusal::Failed => {
                format!("crewdeck on {address} could not answer: {}", plain(message))
            }
        };
        let kind = match reason {
            LinkRefusal::CannotAnswerOthers | LinkRefusal::TurnedOff | LinkRefusal::OffByPolicy => {
                ProblemKind::TurnedAway
            }
            LinkRefusal::NotRunning | LinkRefusal::Failed => ProblemKind::Refused,
        };
        Self::new(kind, text)
    }
}

pub(super) fn plain(text: &str) -> String {
    let is_shown = |c: &char| {
        !c.is_control()
            && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    text.chars()
        .filter(is_shown)
        .take(OTHER_SIDE_MAX_CHARS)
        .collect()
}

fn last_line(errors: &str) -> Option<String> {
    errors
        .lines()
        .rev()
        .map(|line| plain(line.trim()))
        .map(|line| {
            line.trim_start_matches("ssh: ")
                .trim_end_matches('.')
                .to_owned()
        })
        .find(|line| !line.is_empty() && !line.contains(LOST_ON_THE_WAY))
        .map(|line| format!("{line}."))
}

#[cfg(test)]
mod tests {
    use super::{LinkProblem, ProblemKind};
    use crate::computers::wire::LinkRefusal;

    fn kind(exit: i32, errors: &str) -> ProblemKind {
        LinkProblem::of_ended_ssh("box", Some(exit), errors).kind
    }

    #[test]
    fn what_ssh_says_decides_what_the_user_can_do() {
        let changed =
            "@  WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!  @\nHost key verification failed.";
        for (exit, errors, expected) in [
            (255, changed, ProblemKind::ChangedHostKey),
            (
                255,
                "No ED25519 host key is known for box and you have requested strict checking.\nHost key verification failed.",
                ProblemKind::UnknownHostKey,
            ),
            (
                255,
                "me@box: Permission denied (publickey).",
                ProblemKind::SignInRefused,
            ),
            (
                255,
                "ssh: connect to host box port 22: Connection refused",
                ProblemKind::Unreachable,
            ),
            (
                2,
                "error: unrecognized subcommand 'connect'",
                ProblemKind::Versions,
            ),
            (1, "sh: not here", ProblemKind::NoCli),
            (
                255,
                "Received disconnect from 192.0.2.1 port 22:2: Too many authentication failures\r\nDisconnected from 192.0.2.1 port 22",
                ProblemKind::SignInRefused,
            ),
            (
                126,
                "sh: 1: /usr/bin/crewdeck-cli: Permission denied",
                ProblemKind::NoCli,
            ),
            (
                2,
                "/etc/profile: Permission denied\nerror: unrecognized subcommand 'connect'",
                ProblemKind::Versions,
            ),
            (1, "git: Host key verification failed.", ProblemKind::NoCli),
            (1, changed, ProblemKind::NoCli),
        ] {
            assert_eq!(kind(exit, errors), expected, "{errors}");
        }
    }

    #[test]
    fn the_reason_of_a_failed_hop_is_shown_once_and_as_a_sentence() {
        let errors = "ssh: connect to host hop port 22: No route to host\r\nConnection closed by UNKNOWN port 65535\r\n";
        let problem = LinkProblem::of_ended_ssh("box", Some(255), errors);
        assert_eq!(
            problem.message,
            "box cannot be reached. ssh says: connect to host hop port 22: No route to host."
        );
    }

    #[test]
    fn only_a_problem_the_user_must_solve_first_stops_the_new_tries_and_shows_a_command() {
        for (errors, tries, command) in [
            ("Host key verification failed.", false, Some("ssh box")),
            ("Permission denied (publickey).", false, Some("ssh box")),
            ("Connection timed out", true, None),
        ] {
            let problem = LinkProblem::of_ended_ssh("box", Some(255), errors);
            assert_eq!(problem.trying_again_helps(), tries, "{errors}");
            assert_eq!(problem.shown("box").command.as_deref(), command, "{errors}");
        }
    }

    #[test]
    fn a_problem_in_words_alone_names_its_command_and_asks_for_no_new_try() {
        for errors in [
            "REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.",
            "Host key verification failed.",
            "Permission denied (publickey).",
        ] {
            let problem = LinkProblem::of_ended_ssh("my box", Some(255), errors);
            let words = problem.in_words_alone("my box");
            assert!(words.ends_with(". The command is: ssh 'my box'"), "{words}");
            assert!(!words.contains("try again here"), "{words}");
        }
    }

    #[test]
    fn words_from_the_other_side_are_cut_and_lose_their_control_characters() {
        let message = format!("\u{1b}[31mred\u{202e}\n{}", "x".repeat(1000));
        let shown = LinkProblem::of_refusal("box", LinkRefusal::Failed, &message).message;
        assert!(shown.contains("[31mredxxx"), "{shown}");
        assert!(shown.len() < 400, "{shown}");
    }
}

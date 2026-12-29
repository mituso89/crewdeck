use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CheckId, ProjectId, UnknownVariant};

pub const CHECK_AGAIN_OPTION: &str = "check-again";
pub const CHECKS_PER_PROJECT: usize = 5;
pub const CHECK_MINUTES: u32 = 30;
pub const CHECK_MINUTES_MAX: u32 = 24 * 60;
const COMMAND_MAX_CHARS: usize = 1_000;
const SHELL_WORDS: [&str; 13] = [
    "&&", "||", "|", "|&", ";", "&", ">", ">>", "<", "<<", "2>", "2>&1", "&>",
];
const CARD_OUTPUT_LINES: usize = 40;
const CARD_OUTPUT_CHARS: usize = 4_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCheck {
    pub id: CheckId,
    pub project_id: ProjectId,
    pub command: String,
    pub minutes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddProjectCheck {
    pub project_id: ProjectId,
    pub command: String,
    pub minutes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetCheckMinutes {
    pub check_id: CheckId,
    pub minutes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckCommandError {
    Empty,
    TooLong(usize),
    NotOneLine,
    OpenQuote,
    NeedsShell(String),
}

impl fmt::Display for CheckCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("write the command first"),
            Self::TooLong(found) => write!(
                f,
                "a command can have at most {COMMAND_MAX_CHARS} characters; this one has {found}"
            ),
            Self::NotOneLine => f.write_str(
                "a command is one line of text; this one has a line break or another control character",
            ),
            Self::OpenQuote => f.write_str("a quote in this command is opened but never closed"),
            Self::NeedsShell(word) => write!(
                f,
                "crewdeck starts one program without a shell, so `{word}` would not work here; add a second command, or put the steps in a script and name that script"
            ),
        }
    }
}

impl std::error::Error for CheckCommandError {}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CheckCommand(Vec<String>);

impl CheckCommand {
    pub fn from_words(words: Vec<String>) -> Result<Self, CheckCommandError> {
        let found = words.iter().map(|word| word.chars().count()).sum();
        if words.first().is_none_or(|program| program.is_empty()) {
            return Err(CheckCommandError::Empty);
        }
        if words.iter().any(|word| word.chars().any(char::is_control)) {
            return Err(CheckCommandError::NotOneLine);
        }
        if found > COMMAND_MAX_CHARS {
            return Err(CheckCommandError::TooLong(found));
        }
        Ok(Self(words))
    }

    #[must_use]
    pub fn program(&self) -> &str {
        self.0.first().map_or("", String::as_str)
    }

    #[must_use]
    pub fn args(&self) -> &[String] {
        self.0.get(1..).unwrap_or_default()
    }
}

struct Word {
    text: String,
    quoted: bool,
}

fn split(text: &str) -> Result<Vec<Word>, CheckCommandError> {
    let mut words = Vec::new();
    let mut word: Option<Word> = None;
    let mut open = None;
    for ch in text.chars() {
        match open {
            Some(quote) if ch == quote => open = None,
            None if ch.is_whitespace() => words.extend(word.take()),
            _ => {
                let word = word.get_or_insert(Word {
                    text: String::new(),
                    quoted: false,
                });
                if open.is_none() && matches!(ch, '"' | '\'') {
                    open = Some(ch);
                    word.quoted = true;
                } else {
                    word.text.push(ch);
                }
            }
        }
    }
    if open.is_some() {
        return Err(CheckCommandError::OpenQuote);
    }
    words.extend(word);
    Ok(words)
}

impl FromStr for CheckCommand {
    type Err = CheckCommandError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        if text.chars().any(char::is_control) {
            return Err(CheckCommandError::NotOneLine);
        }
        let words = split(text)?;
        if let Some(word) = words
            .iter()
            .find(|word| !word.quoted && SHELL_WORDS.contains(&word.text.as_str()))
        {
            return Err(CheckCommandError::NeedsShell(word.text.clone()));
        }
        Self::from_words(words.into_iter().map(|word| word.text).collect())
    }
}

impl fmt::Display for CheckCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, word) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            write_word(f, word)?;
        }
        Ok(())
    }
}

fn write_word(f: &mut fmt::Formatter<'_>, word: &str) -> fmt::Result {
    let plain = !word.is_empty()
        && !word
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '"' | '\''))
        && !SHELL_WORDS.contains(&word);
    if plain {
        return f.write_str(word);
    }
    if !word.contains('"') {
        return write!(f, "\"{word}\"");
    }
    for (index, part) in word.split('\'').enumerate() {
        if index > 0 {
            f.write_str("\"'\"")?;
        }
        write!(f, "'{part}'")?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckResult {
    Passed,
    Failed,
    TimedOut,
    NotStarted,
}

impl CheckResult {
    pub const ALL: [Self; 4] = [Self::Passed, Self::Failed, Self::TimedOut, Self::NotStarted];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::TimedOut => "timedOut",
            Self::NotStarted => "notStarted",
        }
    }
}

impl FromStr for CheckResult {
    type Err = UnknownVariant;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|result| result.as_str() == value)
            .ok_or_else(|| UnknownVariant(value.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckRun {
    Missing,
    Waiting,
    Ended {
        result: CheckResult,
        took_ms: i64,
        last_output: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredCheck {
    pub command: CheckCommand,
    pub run: CheckRun,
}

impl RequiredCheck {
    fn passed(&self) -> bool {
        matches!(
            self.run,
            CheckRun::Ended {
                result: CheckResult::Passed,
                ..
            }
        )
    }

    #[must_use]
    pub fn failed(&self) -> bool {
        matches!(self.run, CheckRun::Ended { .. }) && !self.passed()
    }

    fn outcome(&self) -> String {
        match &self.run {
            CheckRun::Missing => "has not run".to_owned(),
            CheckRun::Waiting => "waits or runs now".to_owned(),
            CheckRun::Ended {
                result, took_ms, ..
            } => {
                let took = duration(*took_ms);
                match result {
                    CheckResult::Passed => format!("passed in {took}"),
                    CheckResult::Failed => format!("failed in {took}"),
                    CheckResult::TimedOut => format!("was stopped at its time limit, after {took}"),
                    CheckResult::NotStarted => "could not start".to_owned(),
                }
            }
        }
    }

    fn output(&self) -> Option<String> {
        match &self.run {
            CheckRun::Ended { last_output, .. } if self.failed() => {
                Some(last_lines(last_output)).filter(|output| !output.is_empty())
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStanding {
    Passed,
    Missing,
    Waiting,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckedFor {
    ThisTarget,
    AnyTarget,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequiredChecks(pub Vec<RequiredCheck>);

impl RequiredChecks {
    #[must_use]
    pub fn standing(&self) -> CheckStanding {
        if self.0.iter().any(|check| check.run == CheckRun::Waiting) {
            CheckStanding::Waiting
        } else if self.0.iter().any(|check| check.run == CheckRun::Missing) {
            CheckStanding::Missing
        } else if self.0.iter().any(RequiredCheck::failed) {
            CheckStanding::Failed
        } else {
            CheckStanding::Passed
        }
    }

    #[must_use]
    pub fn commands(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|check| check.command.to_string())
            .collect()
    }

    #[must_use]
    pub fn failed(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|check| check.failed())
            .map(|check| check.command.to_string())
            .collect()
    }

    #[must_use]
    pub fn hold_back_reason(&self, commit: &str) -> Option<String> {
        let commit = commit.chars().take(12).collect::<String>();
        let named = |wanted: fn(&RequiredCheck) -> bool| {
            let found = self.0.iter().find(|check| wanted(check))?;
            Some(format!("`{}`", found.command))
        };
        match self.standing() {
            CheckStanding::Passed => None,
            CheckStanding::Failed => named(RequiredCheck::failed).map(|check| {
                format!("the required check {check} did not pass for commit {commit}")
            }),
            CheckStanding::Missing => named(|check| check.run == CheckRun::Missing)
                .map(|check| format!("the required check {check} has not run for commit {commit}")),
            CheckStanding::Waiting => Some(format!(
                "the required checks for commit {commit} have not ended yet"
            )),
        }
    }

    #[must_use]
    pub fn html(&self) -> String {
        if self.0.is_empty() {
            return String::new();
        }
        let lines = self
            .0
            .iter()
            .map(|check| {
                let output = check.output().map_or_else(String::new, |output| {
                    format!("<pre>{}</pre>", escape_html(&output))
                });
                format!(
                    "<li><code>{}</code> {}{output}</li>",
                    escape_html(&check.command.to_string()),
                    check.outcome()
                )
            })
            .collect::<String>();
        format!("<p>Required checks, run by crewdeck on this computer:</p><ul>{lines}</ul>")
    }

    #[must_use]
    pub fn text(&self) -> String {
        self.0
            .iter()
            .map(|check| {
                let output = check
                    .output()
                    .map_or_else(String::new, |output| format!("\n  Last output:\n{output}"));
                format!("- `{}` {}{output}\n", check.command, check.outcome())
            })
            .collect()
    }
}

fn duration(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    match (seconds / 3_600, seconds / 60 % 60, seconds % 60) {
        (0, 0, 0) => "under 1 s".to_owned(),
        (0, 0, seconds) => format!("{seconds} s"),
        (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    }
}

fn last_lines(output: &str) -> String {
    let lines = output.trim_end().lines().collect::<Vec<_>>();
    let shown = lines[lines.len().saturating_sub(CARD_OUTPUT_LINES)..].join("\n");
    let extra = shown.chars().count().saturating_sub(CARD_OUTPUT_CHARS);
    shown.chars().skip(extra).collect()
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::{
        CheckCommand, CheckCommandError, CheckResult, CheckRun, CheckStanding, RequiredCheck,
        RequiredChecks, duration,
    };

    fn words(text: &str) -> Vec<String> {
        text.parse::<CheckCommand>().unwrap().0
    }

    fn check(command: &str, run: CheckRun) -> RequiredCheck {
        RequiredCheck {
            command: command.parse().unwrap(),
            run,
        }
    }

    fn ended(result: CheckResult, last_output: &str) -> CheckRun {
        CheckRun::Ended {
            result,
            took_ms: 125_000,
            last_output: last_output.to_owned(),
        }
    }

    #[test]
    fn a_command_is_split_into_a_program_and_its_arguments() {
        assert_eq!(
            words("  cargo test   --locked "),
            ["cargo", "test", "--locked"]
        );
        assert_eq!(
            words(r#"run "a b" 'c "d"' --x="e f" """#),
            ["run", "a b", "c \"d\"", "--x=e f", ""]
        );
        assert_eq!(
            words(r"C:\tools\check.exe a\b"),
            [r"C:\tools\check.exe", r"a\b"]
        );
    }

    #[test]
    fn a_command_that_needs_a_shell_or_is_broken_is_refused() {
        for (text, error) in [
            ("", CheckCommandError::Empty),
            ("\"\" x", CheckCommandError::Empty),
            ("say \"hi", CheckCommandError::OpenQuote),
            ("one\ntwo", CheckCommandError::NotOneLine),
            ("a && b", CheckCommandError::NeedsShell("&&".to_owned())),
            ("a | b", CheckCommandError::NeedsShell("|".to_owned())),
            ("a > b", CheckCommandError::NeedsShell(">".to_owned())),
        ] {
            assert_eq!(text.parse::<CheckCommand>(), Err(error), "{text}");
        }
        assert_eq!(words("find '|' a&b"), ["find", "|", "a&b"]);
    }

    #[test]
    fn the_shown_text_of_a_command_reads_back_as_the_same_command() {
        for words in [
            vec!["cargo", "test"],
            vec![
                "run",
                "a b",
                "",
                "it's",
                "say \"hi\"",
                "both ' and \"",
                "&&",
            ],
            vec![r"C:\Program Files\x.exe", r"\"],
        ] {
            let command =
                CheckCommand::from_words(words.into_iter().map(str::to_owned).collect()).unwrap();
            assert_eq!(
                command.to_string().parse(),
                Ok(command.clone()),
                "{command}"
            );
        }
    }

    #[test]
    fn every_check_must_pass_and_an_open_run_is_waited_for() {
        let passed = check("a", ended(CheckResult::Passed, ""));
        let failed = check("b", ended(CheckResult::TimedOut, ""));
        let missing = check("c", CheckRun::Missing);
        let waiting = check("d", CheckRun::Waiting);
        for (checks, standing) in [
            (vec![], CheckStanding::Passed),
            (vec![passed.clone()], CheckStanding::Passed),
            (vec![passed.clone(), failed.clone()], CheckStanding::Failed),
            (
                vec![failed.clone(), missing.clone()],
                CheckStanding::Missing,
            ),
            (
                vec![missing, failed, waiting, passed],
                CheckStanding::Waiting,
            ),
        ] {
            assert_eq!(RequiredChecks(checks).standing(), standing);
        }
    }

    #[test]
    fn a_card_shows_each_result_and_only_the_output_of_a_failed_check() {
        let checks = RequiredChecks(vec![
            check("npm \"a <b>\"", ended(CheckResult::Passed, "quiet")),
            check("cargo test", ended(CheckResult::Failed, "one <two>\n\n")),
        ]);
        assert_eq!(
            checks.html(),
            "<p>Required checks, run by crewdeck on this computer:</p><ul><li><code>npm &quot;a &lt;b&gt;&quot;</code> passed in 2 min 5 s</li><li><code>cargo test</code> failed in 2 min 5 s<pre>one &lt;two&gt;</pre></li></ul>"
        );
        assert_eq!(
            checks.hold_back_reason("0123456789abcdef").as_deref(),
            Some("the required check `cargo test` did not pass for commit 0123456789ab")
        );
        assert_eq!(RequiredChecks::default().html(), "");
    }

    #[test]
    fn a_long_output_keeps_its_last_lines() {
        let output = (0..500)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        let text = RequiredChecks(vec![check("a", ended(CheckResult::Failed, &output))]).text();
        assert!(text.ends_with("line 499\n"));
        assert!(text.contains("line 460\n") && !text.contains("line 459\n"));
    }

    #[test]
    fn durations_are_short_and_readable() {
        for (ms, text) in [
            (-5, "under 1 s"),
            (999, "under 1 s"),
            (59_999, "59 s"),
            (60_000, "1 min 0 s"),
            (3_720_000, "1 h 2 min"),
        ] {
            assert_eq!(duration(ms), text);
        }
    }
}

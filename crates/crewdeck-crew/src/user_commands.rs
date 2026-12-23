use crate::read_scope::{
    shell_command_words, shell_executable, shell_script_argument, shell_segments,
};

const CLI: &str = "crewdeck-cli";
const READ_ONLY: [&str; 4] = ["tasks", "task", "cards", "help"];
const VALUE_OPTIONS: [&str; 2] = ["--project", "--data-dir"];
const SCRIPT_DEPTH: usize = 16;

pub(crate) fn acts_as_user(command: &str) -> bool {
    acts_as_user_in(command, 0)
}

fn acts_as_user_in(command: &str, depth: usize) -> bool {
    depth < SCRIPT_DEPTH
        && shell_segments(command).iter().any(|segment| {
            let words = shell_words::split(segment)
                .unwrap_or_else(|_| segment.split_whitespace().map(str::to_owned).collect());
            let words = shell_command_words(&words);
            let unescaped = segment.split_whitespace().collect::<Vec<_>>();
            starts_cli(&words, |_| true)
                || starts_cli(&unescaped, |program| program.contains('\\'))
                || scripts(&words)
                    .iter()
                    .any(|script| acts_as_user_in(script, depth + 1))
        })
}

fn scripts(words: &[&str]) -> Vec<String> {
    words
        .iter()
        .enumerate()
        .filter_map(|(index, word)| {
            let arguments = &words[index + 1..];
            if *word == "eval" {
                return Some(arguments.join(" "));
            }
            if matches!(*word, "-S" | "--split-string") {
                return arguments.first().map(|script| (*script).to_owned());
            }
            if let Some(script) = word.strip_prefix("--split-string=") {
                return Some(script.to_owned());
            }
            shell_executable(word)
                .then(|| shell_script_argument(arguments))
                .flatten()
                .map(str::to_owned)
        })
        .collect()
}

fn starts_cli(words: &[&str], considered: impl Fn(&str) -> bool) -> bool {
    words.iter().enumerate().any(|(index, word)| {
        let names_package = index
            .checked_sub(1)
            .is_some_and(|before| matches!(words[before], "-p" | "--package" | "--bin"));
        is_cli(word)
            && considered(word)
            && !names_package
            && acting_arguments(
                &words[index + 1..],
                words[..index].iter().any(|before| is_xargs(before)),
            )
    })
}

fn is_cli(word: &str) -> bool {
    let name = file_name(word).to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name) == CLI
}

fn is_xargs(word: &str) -> bool {
    matches!(file_name(word), "xargs" | "parallel")
}

fn file_name(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

fn acting_arguments(arguments: &[&str], more_from_input: bool) -> bool {
    let mut positional = Vec::new();
    let mut remaining = arguments.iter();
    while let Some(argument) = remaining.next() {
        if matches!(*argument, "-h" | "--help" | "-V" | "--version") {
            return false;
        }
        if VALUE_OPTIONS.contains(argument) {
            remaining.next();
        } else if !argument.starts_with('-') {
            positional.push(*argument);
        }
    }
    let Some(command) = positional.first() else {
        return more_from_input;
    };
    match *command {
        "schedule" => positional.get(1).is_none_or(|action| *action != "list"),
        "crew-agent" | "assistant-agent" | "reviewer-agent" => {
            positional.len() > 1 || more_from_input
        }
        command if READ_ONLY.contains(&command) => false,
        command => {
            command.contains('$')
                || command
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch == '-')
        }
    }
}

#[cfg(test)]
mod tests {
    use super::acts_as_user;

    #[test]
    fn commands_that_act_as_the_user_are_recognized_in_every_form() {
        for command in [
            "crewdeck-cli answer 0190 merge",
            "crewdeck-cli --data-dir /data answer 0190 merge",
            "crewdeck-cli answer 0190 merge --data-dir=/data",
            "/usr/bin/crewdeck-cli answer 0190 merge",
            "./target/debug/crewdeck-cli --project . answer 0190 merge",
            "'/Applications/crew deck/crewdeck-cli' answer 0190 merge",
            r"C:\tools\crewdeck-cli.exe answer 0190 merge",
            r#"& "C:\Program Files\crewdeck\crewdeck-cli.exe" answer 0190 merge"#,
            "Crewdeck-CLI answer 0190 merge",
            "cd src && crewdeck-cli answer 0190 merge",
            "true; if true; then crewdeck-cli answer 0190 merge; fi",
            "echo $(crewdeck-cli answer 0190 merge)",
            "crewdeck-cli 2>/dev/null answer 0190 merge",
            "crewdeck-\"cli\" ans'wer' 0190 merge",
            "crewdeck-cli \\\n answer 0190 merge",
            "crewdeck-cli $ACTION 0190 merge",
            "sh -c 'crewdeck-cli answer 0190 merge'",
            "/bin/bash -lc \"sh -c 'crewdeck-cli answer 0190 merge'\"",
            "eval crewdeck-cli answer 0190 merge",
            "env crewdeck-cli answer 0190 merge",
            "env -u A B=1 crewdeck-cli answer 0190 merge",
            "env -S 'crewdeck-cli answer 0190 merge'",
            "env sh -c 'crewdeck-cli answer 0190 merge'",
            "A=1 nohup timeout 5 crewdeck-cli answer 0190 merge",
            "echo 0190 | xargs -I{} crewdeck-cli answer {} merge",
            "echo answer 0190 merge | xargs crewdeck-cli",
            "echo 0190 | xargs -I{} sh -c 'crewdeck-cli answer {} merge'",
            "find . -exec crewdeck-cli answer 0190 merge ;",
            "crewdeck-cli run",
            "crewdeck-cli say hello",
            "crewdeck-cli care quick",
            "crewdeck-cli worker-location cloud",
            "crewdeck-cli reviewer-model auto",
            "crewdeck-cli crew-agent claude",
            "crewdeck-cli assistant-agent claude",
            "crewdeck-cli --data-dir /data reviewer-agent auto",
            "echo devin | xargs crewdeck-cli assistant-agent",
            "crewdeck-cli schedule create --name a",
            "crewdeck-cli schedule delete 0190",
            "crewdeck-cli a-later-command",
        ] {
            assert!(acts_as_user(command), "{command}");
        }
    }

    #[test]
    fn reading_and_ordinary_work_are_not_taken_for_the_user() {
        for command in [
            "crewdeck-cli cards --json",
            "crewdeck-cli --data-dir answer tasks",
            "crewdeck-cli task 0190",
            "crewdeck-cli crew-agent --project .",
            "crewdeck-cli assistant-agent",
            "crewdeck-cli --data-dir /data reviewer-agent",
            "crewdeck-cli schedule list",
            "crewdeck-cli --help",
            "crewdeck-cli answer --help",
            "cargo build -p crewdeck-cli",
            "cargo test -p crewdeck-cli answer",
            "cargo test --package crewdeck-cli --locked",
            "ls -l target/debug/crewdeck-cli README.md",
            "grep -rn 'crewdeck-cli answer' docs",
            "git commit -m 'docs: explain crewdeck-cli answer'",
            "cat docs/answer.md",
            "",
        ] {
            assert!(!acts_as_user(command), "{command}");
        }
    }
}

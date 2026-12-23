use crewdeck_types::{
    CLI_READ_COMMANDS, CLI_READ_WITHOUT_VALUE_COMMANDS, CLI_SCHEDULE_READ_COMMAND,
};

use crate::read_scope::{
    shell_assignment, shell_command_words, shell_executable, shell_script_argument, shell_segments,
};

const CLI: &str = "crewdeck-cli";
const VALUE_OPTIONS: [&str; 2] = ["--project", "--data-dir"];
const SCRIPT_DEPTH: usize = 16;
const SHELL_WORDS: [&str; 13] = [
    "!", "if", "then", "else", "elif", "while", "until", "do", "time", "command", "builtin",
    "exec", "coproc",
];
const FIND_STARTS: [&str; 4] = ["-exec", "-execdir", "-ok", "-okdir"];
const LAUNCHERS: [(&str, &[&str], usize); 15] = [
    ("env", &["-u", "--unset", "-C", "--chdir"], 0),
    ("nohup", &[], 0),
    ("setsid", &[], 0),
    ("busybox", &[], 0),
    ("nice", &["-n", "--adjustment"], 0),
    ("ionice", &["-c", "--class", "-n", "--classdata"], 0),
    ("stdbuf", &["-i", "-o", "-e"], 0),
    ("timeout", &["-s", "--signal", "-k", "--kill-after"], 1),
    ("flock", &["-w", "--timeout", "-E"], 1),
    ("watch", &["-n", "--interval"], 0),
    ("strace", &["-o", "-e", "-p", "-u"], 0),
    (
        "sudo",
        &["-u", "--user", "-g", "--group", "-C", "-D", "-h", "-p"],
        0,
    ),
    ("doas", &["-u", "-C"], 0),
    (
        "xargs",
        &[
            "-I",
            "-n",
            "-P",
            "-L",
            "-s",
            "-d",
            "-E",
            "-a",
            "--max-args",
            "--max-procs",
            "--arg-file",
            "--delimiter",
        ],
        0,
    ),
    (
        "parallel",
        &["-j", "--jobs", "-I", "-n", "-a", "--colsep"],
        0,
    ),
];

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
            started(&words).iter().any(|start| {
                starts_cli(start)
                    || script(start).is_some_and(|script| acts_as_user_in(&script, depth + 1))
            }) || started(&unescaped)
                .iter()
                .any(|start| start.words[0].contains('\\') && starts_cli(start))
        })
}

struct Start<'a> {
    words: &'a [&'a str],
    more_from_input: bool,
}

fn started<'a>(words: &'a [&'a str]) -> Vec<Start<'a>> {
    let mut starts = Vec::new();
    let mut open = vec![(words, false)];
    while let Some((words, more_from_input)) = open.pop() {
        let Some(at) = words
            .iter()
            .position(|word| !shell_assignment(word) && !SHELL_WORDS.contains(word))
        else {
            continue;
        };
        let words = &words[at..];
        starts.push(Start {
            words,
            more_from_input,
        });
        let program = file_name(words[0]);
        let arguments = &words[1..];
        if program == "find" {
            for (index, word) in arguments.iter().enumerate() {
                if FIND_STARTS.contains(word) {
                    open.push((&arguments[index + 1..], more_from_input));
                }
            }
        }
        if let Some((_, value_options, values)) =
            LAUNCHERS.iter().find(|(launcher, ..)| *launcher == program)
        {
            let rest = after_options(arguments, value_options, *values);
            open.push((rest, more_from_input || is_xargs(program)));
        }
    }
    starts
}

fn after_options<'a>(
    arguments: &'a [&'a str],
    value_options: &[&str],
    mut values: usize,
) -> &'a [&'a str] {
    let mut index = 0;
    while let Some(argument) = arguments.get(index) {
        if value_options.contains(argument) {
            index += 2;
        } else if argument.starts_with('-') || shell_assignment(argument) {
            index += 1;
        } else if values > 0 {
            values -= 1;
            index += 1;
        } else {
            break;
        }
    }
    arguments.get(index..).unwrap_or_default()
}

fn script(start: &Start<'_>) -> Option<String> {
    let (program, arguments) = start.words.split_first()?;
    if *program == "eval" {
        return Some(arguments.join(" "));
    }
    if file_name(program) == "env" {
        return arguments.iter().enumerate().find_map(|(index, word)| {
            if matches!(*word, "-S" | "--split-string") {
                return arguments.get(index + 1).map(|script| (*script).to_owned());
            }
            word.strip_prefix("--split-string=").map(str::to_owned)
        });
    }
    shell_executable(program)
        .then(|| shell_script_argument(arguments))
        .flatten()
        .map(str::to_owned)
}

fn starts_cli(start: &Start<'_>) -> bool {
    let program = start.words[0];
    let arguments = &start.words[1..];
    if is_cli(program) {
        return acting_arguments(arguments, start.more_from_input);
    }
    let own_arguments = arguments.iter().position(|word| *word == "--");
    let (options, own_arguments) = match own_arguments {
        Some(at) => (&arguments[..at], &arguments[at + 1..]),
        None => return false,
    };
    file_name(program) == "cargo"
        && options.iter().any(|word| matches!(*word, "run" | "r"))
        && options
            .iter()
            .any(|word| is_cli(word.rsplit('=').next().unwrap_or(word)))
        && acting_arguments(own_arguments, start.more_from_input)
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
        "schedule" => positional
            .get(1)
            .is_none_or(|action| *action != CLI_SCHEDULE_READ_COMMAND),
        command if CLI_READ_WITHOUT_VALUE_COMMANDS.contains(&command) => {
            positional.len() > 1 || more_from_input
        }
        command if command == "help" || CLI_READ_COMMANDS.contains(&command) => false,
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
            "xargs -n 1 -P 4 env A=1 crewdeck-cli answer 0190",
            "timeout -k 5 10 nice -n 5 crewdeck-cli answer 0190 merge",
            "command exec crewdeck-cli answer 0190 merge",
            "if crewdeck-cli answer 0190 merge; then true; fi",
            "cargo run -q -p crewdeck-cli -- answer 0190 merge",
            "cargo run --bin=crewdeck-cli -- --data-dir /data answer 0190 merge",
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
            "grep -rn crewdeck-cli docs",
            "rg -c crewdeck-cli answer",
            "ls crates/crewdeck-cli src",
            "git log -- crates/crewdeck-cli docs",
            "git add crates/crewdeck-cli docs",
            "which crewdeck-cli answer",
            "rm -rf target/crewdeck-cli build",
            "find crates/crewdeck-cli src -name answer",
            "find . -name crewdeck-cli -exec ls {} ;",
            "echo docs | xargs -0 grep -rn crewdeck-cli answer",
            "env A=1 grep -rn crewdeck-cli docs",
            "sh -c 'grep -rn crewdeck-cli docs'",
            "echo crewdeck-cli answer",
            "cargo run -p crewdeck-cli -- cards",
            "cargo run -p xtask -- answer",
            "",
        ] {
            assert!(!acts_as_user(command), "{command}");
        }
    }
}

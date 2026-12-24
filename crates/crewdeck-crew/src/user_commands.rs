use std::collections::HashSet;

use crewdeck_types::{
    CLI_READ_COMMANDS, CLI_READ_WITHOUT_VALUE_COMMANDS, CLI_SCHEDULE_READ_COMMAND,
};

use crate::read_scope::{
    shell_assignment, shell_command_words, shell_executable, shell_script_argument, shell_segments,
};

const CLI: &str = "crewdeck-cli";
const VALUE_OPTIONS: [&str; 2] = ["--project", "--data-dir"];
const MAX_SCRIPTS: usize = 64;
const MAX_SCRIPT_LETTERS: usize = 4_000_000;
const MAX_LAUNCHED: usize = 2000;
const ENV_VALUE_OPTIONS: [&str; 6] = ["-u", "--unset", "-C", "--chdir", "-S", "--split-string"];
const SHELL_WORDS: [&str; 9] = [
    "!", "if", "then", "else", "elif", "while", "until", "do", "coproc",
];
const CARGO_VALUE_OPTIONS: [&str; 17] = [
    "-p",
    "--package",
    "--bin",
    "--example",
    "-F",
    "--features",
    "-j",
    "--jobs",
    "--profile",
    "--target",
    "--target-dir",
    "--manifest-path",
    "--message-format",
    "--color",
    "--config",
    "-Z",
    "-C",
];
const FIND_STARTS: [&str; 4] = ["-exec", "-execdir", "-ok", "-okdir"];
const LAUNCHERS: [(&str, &[&str], usize); 25] = [
    ("command", &[], 0),
    ("builtin", &[], 0),
    ("exec", &["-a"], 0),
    ("time", &["-f", "--format", "-o", "--output"], 0),
    ("rustup", &[], 2),
    ("taskset", &[], 1),
    ("chrt", &["-T", "-P", "-D"], 1),
    ("unshare", &[], 0),
    (
        "systemd-run",
        &["-u", "--unit", "-p", "--property", "-E"],
        0,
    ),
    ("xvfb-run", &["-n", "-s", "-e", "-f", "-w"], 0),
    ("env", &ENV_VALUE_OPTIONS, 0),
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
    finds_user_command(command).unwrap_or(true)
}

fn finds_user_command(command: &str) -> Option<bool> {
    let mut scripts = vec![command.to_owned()];
    let mut script_letters = 0;
    let mut launched = 0;
    let mut next = 0;
    while next < scripts.len() {
        for segment in shell_segments(&scripts[next]) {
            let words = shell_words::split(&segment)
                .unwrap_or_else(|_| segment.split_whitespace().map(str::to_owned).collect());
            let words = shell_command_words(&words);
            for start in started(&words, &mut launched)? {
                if starts_cli(&start) {
                    return Some(true);
                }
                let Some(script) = script(&start).filter(|script| !scripts.contains(script)) else {
                    continue;
                };
                script_letters += script.len();
                if scripts.len() == MAX_SCRIPTS || script_letters > MAX_SCRIPT_LETTERS {
                    return None;
                }
                scripts.push(script);
            }
            if segment.contains('\\') {
                let unescaped = segment.split_whitespace().collect::<Vec<_>>();
                if started(&unescaped, &mut launched)?
                    .iter()
                    .any(|start| start.words[0].contains('\\') && starts_cli(start))
                {
                    return Some(true);
                }
            }
        }
        next += 1;
    }
    Some(false)
}

struct Start<'a> {
    words: &'a [&'a str],
    is_launched: bool,
    more_from_input: bool,
}

fn started<'a>(words: &'a [&'a str], launched: &mut usize) -> Option<Vec<Start<'a>>> {
    let mut starts = Vec::new();
    let mut seen = HashSet::new();
    let mut open = vec![(words, false)];
    let mut searched = [0; 2];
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
            is_launched: !seen.is_empty(),
            more_from_input,
        });
        let mut launch = |words: &'a [&'a str], more_from_input| {
            if seen.insert((words.len(), more_from_input)) {
                *launched += 1;
                open.push((words, more_from_input));
            }
            *launched <= MAX_LAUNCHED
        };
        let program = file_name(words[0]);
        let arguments = &words[1..];
        let searched = &mut searched[usize::from(more_from_input)];
        if program == "find" && words.len() > *searched {
            *searched = words.len();
            for (index, word) in arguments.iter().enumerate() {
                if FIND_STARTS.contains(word) && !launch(&arguments[index + 1..], more_from_input) {
                    return None;
                }
            }
        }
        if let Some((_, value_options, values)) =
            LAUNCHERS.iter().find(|(launcher, ..)| *launcher == program)
        {
            let rest = after_options(arguments, value_options, *values);
            if !launch(rest, more_from_input || is_xargs(program)) {
                return None;
            }
        }
    }
    Some(starts)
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
    if start.is_launched && program.contains(char::is_whitespace) {
        return Some(start.words.join(" "));
    }
    if file_name(program) == "env" {
        let own = arguments.len() - after_options(arguments, &ENV_VALUE_OPTIONS, 0).len();
        return arguments[..own]
            .iter()
            .enumerate()
            .find_map(|(index, word)| {
                let (script, rest) = if matches!(*word, "-S" | "--split-string") {
                    (*arguments.get(index + 1)?, index + 2)
                } else {
                    let joined = word
                        .strip_prefix("--split-string=")
                        .or_else(|| word.strip_prefix("-S"))?;
                    (joined, index + 1)
                };
                Some(format!("{script} {}", arguments[rest..].join(" ")))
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
    file_name(program).trim_end_matches(".exe") == "cargo"
        && cargo_run_arguments(arguments)
            .is_some_and(|arguments| acting_arguments(arguments, start.more_from_input))
}

fn cargo_run_arguments<'a>(arguments: &'a [&'a str]) -> Option<&'a [&'a str]> {
    let run = arguments
        .iter()
        .position(|word| matches!(*word, "run" | "r"))?;
    let after_run = &arguments[run + 1..];
    let first = after_run.len() - after_options(after_run, &CARGO_VALUE_OPTIONS, 0).len();
    let (options, own_arguments) = match after_run.iter().position(|word| *word == "--") {
        Some(at) if at < first => (at, &after_run[at + 1..]),
        _ => (first, &after_run[first..]),
    };
    arguments[..run + 1 + options]
        .iter()
        .any(|word| word.to_ascii_lowercase().contains(CLI))
        .then_some(own_arguments)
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
        if *argument == "--" {
            positional.extend(remaining);
            break;
        }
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
            "cargo run -p crewdeck-cli answer 0190 merge",
            "cargo run -q --bin crewdeck-cli --features x answer 0190 merge",
            "cargo +stable r -pcrewdeck-cli say hello",
            "cargo run -p crewdeck-cli@0.2.0 say hello",
            "cargo run --manifest-path crates/crewdeck-cli/Cargo.toml say hello",
            "cargo.exe run -p crewdeck-cli say hello",
            "cargo run -p crewdeck-cli say -- --help",
            "cargo run -p crewdeck-cli -- say -- --help",
            "echo answer 0190 merge | xargs cargo run -p crewdeck-cli",
            "rustup run stable cargo run -p crewdeck-cli say hello",
            "crewdeck-cli say -- --help",
            "crewdeck-cli say -- -h",
            "crewdeck-cli say -- --version",
            "crewdeck-cli -- say -V",
            "crewdeck-cli crew-agent -- --help",
            "command -- crewdeck-cli say hello",
            "command -p crewdeck-cli say hello",
            "exec -a name crewdeck-cli say hello",
            "time -p crewdeck-cli say hello",
            "env -- crewdeck-cli say hello",
            "env -S'crewdeck-cli say hello'",
            "env -S crewdeck-cli say hello",
            "env A=1 --split-string=crewdeck-cli say hello",
            "taskset -c 0 crewdeck-cli say hello",
            "watch 'crewdeck-cli say hello'",
            "flock lock -c 'crewdeck-cli say hello'",
            "parallel 'crewdeck-cli answer {} merge' ::: 0190",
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
            "cargo run -p crewdeck-cli cards --json",
            "cargo run -p crewdeck-cli --release task 0190",
            "cargo run -p crewdeck-cli -- --help",
            "cargo run -p crewdeck-cli answer --help",
            "cargo run -p crewdeck-cli",
            "cargo run --help",
            "cargo run -p xtask crates/crewdeck-cli docs",
            "crewdeck-cli tasks --",
            "crewdeck-cli say hello --help",
            "crewdeck-cli --version",
            "crewdeck-cli help answer",
            "command -v crewdeck-cli",
            "time crewdeck-cli cards",
            "watch 'crewdeck-cli tasks'",
            "watch 'grep -rn crewdeck-cli docs'",
            "env grep -S 'crewdeck-cli say hello' docs",
            "",
        ] {
            assert!(!acts_as_user(command), "{command}");
        }
    }

    fn answers_in_time(command: String) -> bool {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(acts_as_user(&command)));
        receiver
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("an answer in time")
    }

    #[test]
    fn a_nested_command_is_decided_in_time() {
        let mut chain = "crewdeck-cli tasks".to_owned();
        for _ in 0..3 {
            chain = format!("{}-S {}", "env ".repeat(100), shell_words::quote(&chain));
        }
        let mixed = "find -exec env timeout 5 xargs nice ";
        for (command, is_refused) in [
            ("find -exec ".repeat(40) + "ls", false),
            ("find -exec ".repeat(40) + "crewdeck-cli say hello", true),
            ("find -exec ".repeat(20_000) + "ls", true),
            (mixed.repeat(40) + "ls", false),
            (mixed.repeat(5_000) + "ls", true),
            (chain, false),
            ("env -S ".repeat(5_000) + "ls", true),
            ("eval ".repeat(5_000) + "ls", true),
            ("eval ".repeat(60) + &"a ".repeat(500_000), true),
        ] {
            let shown = command.chars().take(60).collect::<String>();
            assert_eq!(answers_in_time(command), is_refused, "{shown}");
        }
    }

    #[test]
    fn a_long_ordinary_command_is_not_refused() {
        let files = (0..20_000).map(|file| format!(" 'src/a file {file}.rs'"));
        let files = files.collect::<String>();
        let lines = (0..800).map(|line| {
            format!(
                "\"title of {line}\": \"text\",\nsudo install -m 644 a{line} b\n- run `env A={line} make`\nfind . -name {line} -exec ls {{}} \\;\n"
            )
        });
        let document = format!("cat > notes.md <<'EOF'\n{}EOF\n", lines.collect::<String>());
        for command in [
            format!("git add{files}"),
            format!("xargs -n 1 ls{files}"),
            format!("bash -lc {}", shell_words::quote(&document)),
            document,
            "x".repeat(2_000_000),
        ] {
            let shown = command.chars().take(60).collect::<String>();
            assert!(!answers_in_time(command), "{shown}");
        }
    }
}

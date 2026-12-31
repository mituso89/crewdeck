use crate::read_scope::{
    NESTED_SHELL_SCAN_MAX_DEPTH, NestedShellCommand, nested_shell_command, shell_invocation,
    shell_segments,
};

const LAUNCHERS: &[&str] = &[
    "!",
    "if",
    "elif",
    "while",
    "until",
    "exec",
    "env",
    "sudo",
    "doas",
    "nohup",
    "setsid",
    "nice",
    "ionice",
    "timeout",
    "gtimeout",
    "stdbuf",
    "caffeinate",
    "xargs",
    "watch",
    "sshpass",
];
const LAUNCHER_NAME_OPTIONS: &[&str] = &["-u", "-g", "--user", "--group"];
const SSH_OPTIONS_WITH_A_VALUE: &str = "BDEFIJLOPQRSWbceilmopw";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SshUse {
    ReachesAComputer,
    RunsCrewdeckThere,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Here,
    There,
}

pub(crate) fn ssh_use(command: &str) -> Option<SshUse> {
    scan(command, Side::Here, 0)
}

fn scan(command: &str, side: Side, depth: usize) -> Option<SshUse> {
    if depth >= NESTED_SHELL_SCAN_MAX_DEPTH {
        return None;
    }
    let mut found = None;
    let mut document_end: Option<String> = None;
    for segment in shell_segments(command) {
        let words = shell_words::split(&segment)
            .unwrap_or_else(|_| segment.split_whitespace().map(str::to_owned).collect());
        if let Some(end) = &document_end {
            if words.as_slice() == std::slice::from_ref(end) {
                document_end = None;
            } else {
                found = found.max(scan(&segment, Side::There, depth + 1));
            }
            continue;
        }
        for word in words
            .iter()
            .filter(|word| word.contains("$(") || word.contains('`'))
        {
            found = found.max(scan(&word.replace('`', ";"), side, depth + 1));
        }
        let Some(started) = started_program(&words) else {
            continue;
        };
        if let Some(
            NestedShellCommand::Subprocess(script) | NestedShellCommand::SameShell(script),
        ) = nested_shell_command(&started)
        {
            found = found.max(scan(&script, side, depth + 1));
        }
        let Some((program, arguments)) = started.split_first() else {
            continue;
        };
        match program_name(program).as_str() {
            "crewdeck" | "crewdeck-cli" if side == Side::There => {
                found = Some(SshUse::RunsCrewdeckThere);
            }
            "ssh" => {
                let Some(remote) = ssh_remote_command(arguments) else {
                    continue;
                };
                found = found.max(Some(SshUse::ReachesAComputer)).max(scan(
                    &remote,
                    Side::There,
                    depth + 1,
                ));
                for text in words.iter().filter_map(|word| word.strip_prefix("<<<")) {
                    found = found.max(scan(text, Side::There, depth + 1));
                }
                document_end = here_document_end(&words);
            }
            "sftp" if arguments.iter().any(|word| !word.starts_with('-')) => {
                found = found.max(Some(SshUse::ReachesAComputer));
            }
            "scp" | "rsync" if arguments.iter().any(|word| is_remote_operand(word)) => {
                found = found.max(Some(SshUse::ReachesAComputer));
            }
            _ => {}
        }
    }
    found
}

fn started_program(words: &[String]) -> Option<Vec<String>> {
    let invocation = shell_invocation(words)?;
    let first = invocation.first()?;
    let start = if LAUNCHERS.contains(&program_name(first).as_str()) {
        1 + invocation.windows(2).position(|pair| {
            !LAUNCHER_NAME_OPTIONS.contains(&pair[0]) && is_program_of_interest(pair[1])
        })?
    } else {
        0
    };
    Some(
        invocation[start..]
            .iter()
            .map(|word| (*word).to_owned())
            .collect(),
    )
}

fn is_program_of_interest(word: &str) -> bool {
    matches!(
        program_name(word).as_str(),
        "ssh"
            | "scp"
            | "sftp"
            | "rsync"
            | "crewdeck"
            | "crewdeck-cli"
            | "sh"
            | "bash"
            | "dash"
            | "ash"
            | "ksh"
            | "zsh"
    )
}

fn program_name(word: &str) -> String {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_ascii_lowercase();
    name.strip_suffix(".exe").map(str::to_owned).unwrap_or(name)
}

fn ssh_remote_command(arguments: &[String]) -> Option<String> {
    let mut has_host = false;
    let mut options_ended = false;
    let mut index = 0;
    while let Some(argument) = arguments.get(index) {
        let options = argument
            .strip_prefix('-')
            .filter(|options| !options.is_empty() && !options_ended);
        match options {
            Some("-") => options_ended = true,
            Some(options) => {
                let value = options.find(|option| SSH_OPTIONS_WITH_A_VALUE.contains(option));
                if value.is_some_and(|at| at + 1 == options.len()) {
                    index += 1;
                }
            }
            None if has_host => return Some(arguments[index..].join(" ")),
            None => has_host = true,
        }
        index += 1;
    }
    has_host.then(String::new)
}

fn here_document_end(words: &[String]) -> Option<String> {
    let at = words
        .iter()
        .position(|word| word.starts_with("<<") && !word.starts_with("<<<"))?;
    let end = words[at].trim_start_matches(['<', '-']);
    if end.is_empty() {
        words.get(at + 1).cloned()
    } else {
        Some(end.to_owned())
    }
}

fn is_remote_operand(word: &str) -> bool {
    if word.starts_with('-') {
        return false;
    }
    if word.starts_with("scp://") || word.contains("]:") {
        return true;
    }
    let Some((host, path)) = word.split_once(':') else {
        return false;
    };
    let is_drive = host.len() == 1 && path.starts_with(['/', '\\']);
    !host.is_empty()
        && !host.contains('/')
        && !is_drive
        && !path.starts_with(':')
        && !path.starts_with("//")
}

#[cfg(test)]
mod tests {
    use super::{SshUse, ssh_use};

    #[test]
    fn commands_that_reach_another_computer_are_found() {
        for command in [
            "ssh mac-mini",
            "ssh mac-mini uptime",
            "ssh -p 2222 -i key -vvo BatchMode=yes me@192.168.1.20 -t 'ls -la'",
            "ssh -- mac-mini uptime",
            "/usr/bin/ssh mac-mini uptime",
            "'C:\\Windows\\System32\\OpenSSH\\ssh.exe' mac-mini uptime",
            "cd src && ssh mac-mini uptime | tee log",
            "LC_ALL=C ssh mac-mini uptime",
            "timeout 5 ssh mac-mini uptime",
            "sshpass -p x ssh mac-mini uptime",
            "if ! ssh mac-mini true; then echo off; fi",
            "for host in mac-mini dell; do ssh $host uptime; done",
            "bash -lc 'ssh mac-mini uptime'",
            "out=$(ssh mac-mini uptime)",
            "echo \"load: $(ssh mac-mini uptime)\"",
            "echo \"load: `ssh mac-mini uptime`\"",
            "scp notes.txt mac-mini:",
            "scp me@mac-mini:/tmp/log .",
            "scp scp://mac-mini/log .",
            "scp '[fe80::1]:/tmp/log' .",
            "sftp mac-mini",
            "rsync -av -e 'ssh -p 2222' src/ mac-mini:src/",
        ] {
            assert_eq!(
                ssh_use(command),
                Some(SshUse::ReachesAComputer),
                "{command}"
            );
        }
    }

    #[test]
    fn commands_that_run_crewdeck_on_the_other_computer_are_found() {
        for command in [
            "ssh mac-mini crewdeck-cli tasks",
            "ssh mac-mini crewdeck",
            "ssh mac-mini -t crewdeck-cli tasks",
            "ssh mac-mini '/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli' tasks",
            "ssh mac-mini 'cd work && ~/bin/crewdeck-cli tasks'",
            "ssh mac-mini \"bash -lc 'crewdeck-cli tasks'\"",
            "ssh mac-mini bash -lc 'crewdeck-cli tasks'",
            "ssh mac-mini nohup crewdeck-cli run",
            "ssh mac-mini 'A=1 sudo -u me crewdeck-cli run'",
            "ssh dell ssh mac-mini crewdeck-cli tasks",
            "ssh mac-mini 'echo \"$(crewdeck-cli tasks)\"'",
            "ssh mac-mini bash -s <<'EOF'\ncd work\ncrewdeck-cli tasks\nEOF",
            "ssh mac-mini << EOF\ncrewdeck-cli tasks\nEOF",
            "ssh mac-mini <<<'crewdeck-cli tasks'",
            "ssh mac-mini <<< 'crewdeck-cli tasks'",
            "timeout 5 ssh mac-mini crewdeck-cli tasks",
            "bash -c 'ssh mac-mini crewdeck-cli tasks'",
            "ssh mac-mini uptime; ssh mac-mini crewdeck-cli tasks; ssh dell uptime",
        ] {
            assert_eq!(
                ssh_use(command),
                Some(SshUse::RunsCrewdeckThere),
                "{command}"
            );
        }
    }

    #[test]
    fn commands_that_only_name_crewdeck_there_are_not_taken_for_running_it() {
        for command in [
            "ssh mac-mini which crewdeck-cli",
            "ssh mac-mini 'cd crewdeck && git status'",
            "ssh mac-mini sudo -u crewdeck ls",
            "ssh crewdeck uptime",
            "ssh mac-mini uptime && crewdeck-cli tasks",
            "ssh mac-mini <<EOF\nuptime\nEOF\ncrewdeck-cli tasks",
            "scp crewdeck-cli mac-mini:bin/",
        ] {
            assert_eq!(
                ssh_use(command),
                Some(SshUse::ReachesAComputer),
                "{command}"
            );
        }
    }

    #[test]
    fn unrelated_commands_are_left_alone() {
        for command in [
            "",
            "cargo test --locked",
            "crewdeck-cli tasks",
            "ssh",
            "ssh -V",
            "ssh -Q cipher",
            "ssh-keygen -l -f key.pub",
            "grep -rn ssh docs",
            "cat docs/ssh",
            "echo ssh mac-mini",
            "sudo ls ssh-notes",
            "git commit -m 'ssh mac-mini crewdeck-cli tasks'",
            "scp a.txt b.txt",
            "scp C:/a.txt b.txt",
            "sftp -h",
            "rsync -a src/ copy/",
            "rsync -a --exclude=a:b src/ copy/",
            "rsync rsync://mirror.example/module/ copy/",
            "rsync mirror.example::module/ copy/",
        ] {
            assert_eq!(ssh_use(command), None, "{command}");
        }
    }

    #[test]
    fn deeply_nested_commands_end_the_search() {
        let command = format!("{}uptime", "ssh mac-mini ".repeat(200));
        assert_eq!(ssh_use(&command), Some(SshUse::ReachesAComputer));
    }
}

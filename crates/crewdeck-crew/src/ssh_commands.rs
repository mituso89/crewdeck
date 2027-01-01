use crate::read_scope::{
    NESTED_SHELL_SCAN_MAX_DEPTH, NestedShellCommand, ShellScript, nested_shell_command,
    shell_assignment, shell_command_words, shell_executable, shell_script,
};

struct Launcher {
    name: &'static str,
    letters_with_a_value: &'static str,
    names_with_a_value: &'static [&'static str],
    operands: usize,
}

const fn launcher(
    name: &'static str,
    letters_with_a_value: &'static str,
    names_with_a_value: &'static [&'static str],
    operands: usize,
) -> Launcher {
    Launcher {
        name,
        letters_with_a_value,
        names_with_a_value,
        operands,
    }
}

const LAUNCHERS: &[Launcher] = &[
    launcher("!", "", &[], 0),
    launcher("if", "", &[], 0),
    launcher("elif", "", &[], 0),
    launcher("while", "", &[], 0),
    launcher("until", "", &[], 0),
    launcher("then", "", &[], 0),
    launcher("do", "", &[], 0),
    launcher("else", "", &[], 0),
    launcher("command", "", &[], 0),
    launcher("builtin", "", &[], 0),
    launcher("time", "fo", &["format", "output"], 0),
    launcher("exec", "a", &[], 0),
    launcher("env", "uC", &["unset", "chdir"], 0),
    launcher(
        "sudo",
        "CDghpRrTtUu",
        &[
            "user",
            "group",
            "host",
            "prompt",
            "chdir",
            "chroot",
            "role",
            "type",
            "close-from",
            "other-user",
            "command-timeout",
        ],
        0,
    ),
    launcher("doas", "uCa", &[], 0),
    launcher("nohup", "", &[], 0),
    launcher("setsid", "", &[], 0),
    launcher("nice", "n", &["adjustment"], 0),
    launcher("ionice", "cnpPu", &["class", "classdata"], 0),
    launcher("timeout", "ks", &["kill-after", "signal"], 1),
    launcher("gtimeout", "ks", &["kill-after", "signal"], 1),
    launcher("stdbuf", "ioe", &["input", "output", "error"], 0),
    launcher("caffeinate", "tw", &[], 0),
    launcher(
        "xargs",
        "adEIJLnPRSs",
        &[
            "arg-file",
            "delimiter",
            "max-args",
            "max-procs",
            "max-chars",
            "process-slot-var",
        ],
        0,
    ),
    launcher("watch", "nq", &["interval", "equexit"], 0),
    launcher("sshpass", "pfdP", &[], 0),
];
const SSH_OPTIONS_WITH_A_VALUE: &str = "BDEFIJLOPQRSWbceilmopw";
const EXPANSION: &str = "$()";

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

fn scan(text: &str, side: Side, depth: usize) -> Option<SshUse> {
    if depth >= NESTED_SHELL_SCAN_MAX_DEPTH {
        return None;
    }
    let mut found = None;
    for command in simple_commands(text) {
        let Some(started) = started_program(&command) else {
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

struct Enclosing {
    closer: char,
    command: String,
    double: bool,
}

struct HereDocument {
    end: String,
    strips_tabs: bool,
    expands: bool,
}

impl HereDocument {
    fn parse(after_operator: &str) -> (Self, &str) {
        let text = after_operator
            .strip_prefix('-')
            .unwrap_or(after_operator)
            .trim_start_matches([' ', '\t']);
        let length = text
            .find(|ch: char| ch.is_whitespace() || ";&|<>()".contains(ch))
            .unwrap_or(text.len());
        let (word, rest) = text.split_at(length);
        let end = word.replace(['\'', '"', '\\'], "");
        let document = Self {
            strips_tabs: after_operator.starts_with('-'),
            expands: end == word,
            end,
        };
        (document, rest)
    }

    fn split_body<'a>(&self, text: &'a str) -> Option<(&'a str, &'a str)> {
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            let mut content = line.trim_end_matches(['\r', '\n']);
            if self.strips_tabs {
                content = content.trim_start_matches('\t');
            }
            if content == self.end {
                return Some((&text[..at], &text[at + line.len()..]));
            }
            at += line.len();
        }
        None
    }
}

fn simple_commands(text: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut texts = vec![text.to_owned()];
    while let Some(text) = texts.pop() {
        let mut rest = text.as_str();
        let mut command = String::new();
        let mut double = false;
        let mut enclosing: Vec<Enclosing> = Vec::new();
        let mut documents: Vec<HereDocument> = Vec::new();
        while let Some(ch) = rest.chars().next() {
            let after = &rest[ch.len_utf8()..];
            let starts_word =
                !double && (command.is_empty() || command.ends_with(char::is_whitespace));
            if ch == '\\' {
                let length = rest.chars().take(2).map(char::len_utf8).sum();
                command.push_str(&rest[..length]);
                rest = &rest[length..];
            } else if ch == '\'' && !double {
                let length = after.find('\'').map_or(rest.len(), |at| at + 2);
                command.push_str(&rest[..length]);
                rest = &rest[length..];
            } else if let Some(outer) =
                enclosing.pop_if(|outer| outer.closer == ch && !(ch == ')' && double))
            {
                let inner = std::mem::replace(&mut command, outer.command);
                if ch != '}' {
                    commands.push(inner);
                }
                double = outer.double;
                rest = after;
            } else if let Some((length, closer)) = expansion(rest, double) {
                command.push_str(EXPANSION);
                enclosing.push(Enclosing {
                    closer,
                    command: std::mem::take(&mut command),
                    double,
                });
                double = closer == '}';
                rest = &rest[length..];
            } else if double || ch == '"' {
                double ^= ch == '"';
                command.push(ch);
                rest = after;
            } else if let Some(after_operator) = rest.strip_prefix("<<<") {
                command.push_str(" < ");
                rest = after_operator;
            } else if let Some(after_operator) = rest.strip_prefix("<<") {
                let (document, after_word) = HereDocument::parse(after_operator);
                if !reads_commands(&command) {
                    documents.push(document);
                }
                command.push(' ');
                rest = after_word;
            } else if ch == '#' && starts_word {
                rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            } else if matches!(ch, ';' | '|' | '(' | ')' | '\n')
                || (ch == '&' && !command.ends_with(['<', '>']))
                || (ch == '{' && starts_word && after.starts_with(char::is_whitespace))
            {
                commands.push(std::mem::take(&mut command));
                rest = after;
                if ch == '(' {
                    enclosing.push(Enclosing {
                        closer: ')',
                        command: String::new(),
                        double,
                    });
                }
                if ch == '\n' {
                    for document in documents.drain(..) {
                        let Some((body, after_body)) = document.split_body(rest) else {
                            continue;
                        };
                        if document.expands {
                            texts.push(format!(": \"{}\"", body.replace('"', " ")));
                        }
                        rest = after_body;
                    }
                }
            } else {
                command.push(ch);
                rest = after;
            }
        }
        commands.push(command);
        commands.extend(enclosing.into_iter().map(|outer| outer.command));
    }
    commands
}

fn expansion(text: &str, double: bool) -> Option<(usize, char)> {
    if text.starts_with("$(") || (!double && (text.starts_with("<(") || text.starts_with(">("))) {
        Some((2, ')'))
    } else if text.starts_with("${") {
        Some((2, '}'))
    } else {
        text.starts_with('`').then_some((1, '`'))
    }
}

fn reads_commands(command: &str) -> bool {
    started_program(command).is_some_and(|started| {
        shell_executable(&started[0]) && matches!(shell_script(&started[1..]), ShellScript::Input)
    })
}

fn started_program(command: &str) -> Option<Vec<String>> {
    let words = shell_words::split(command)
        .unwrap_or_else(|_| command.split_whitespace().map(str::to_owned).collect());
    let command_words = shell_command_words(&words);
    let mut started = command_words.as_slice();
    loop {
        while started.first().is_some_and(|word| shell_assignment(word)) {
            started = &started[1..];
        }
        let name = program_name(started.first()?);
        let Some(launcher) = LAUNCHERS.iter().find(|launcher| launcher.name == name) else {
            return Some(started.iter().map(|word| (*word).to_owned()).collect());
        };
        started = &started[1..];
        while let Some(option) = started.first().filter(|word| word.starts_with('-')) {
            if launcher.name == "command" && option.contains(['v', 'V']) {
                return None;
            }
            let has_value = value_is_next_word(
                option,
                launcher.letters_with_a_value,
                launcher.names_with_a_value,
            );
            started = started.get(1 + usize::from(has_value)..)?;
            if *option == "--" {
                break;
            }
        }
        started = started.get(launcher.operands..)?;
    }
}

fn value_is_next_word(option: &str, letters: &str, names: &[&str]) -> bool {
    if let Some(name) = option.strip_prefix("--") {
        return names.contains(&name);
    }
    option
        .find(|letter| letters.contains(letter))
        .is_some_and(|at| at + 1 == option.len())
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
        if argument == "--" && !options_ended {
            options_ended = true;
        } else if argument.len() > 1 && argument.starts_with('-') && !options_ended {
            index += usize::from(value_is_next_word(argument, SSH_OPTIONS_WITH_A_VALUE, &[]));
        } else if has_host {
            return Some(arguments[index..].join(" "));
        } else {
            has_host = true;
        }
        index += 1;
    }
    has_host.then(String::new)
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
            "rsync -az --exclude={node_modules,target} ./ mac-mini:src/",
            "rsync -a $(pwd)/ mac-mini:src/",
            "scp notes.txt ${HOST}:/tmp/",
            "scp notes.txt ${HOST:-mac-mini}:/tmp/",
            "scp {a,b}.txt mac-mini:",
            "scp <(date) mac-mini:now",
            "scp notes.txt 2>&1 mac-mini:",
            "cat hosts | xargs -I{} ssh {} uptime",
            "cat hosts | xargs -I {} -P 4 ssh {} uptime",
            "timeout --signal KILL -k 5 60 ssh mac-mini uptime",
            "sudo -nu me -- env -u A B=1 ssh mac-mini uptime",
            "# the mini's load\ncd x && ssh mac-mini uptime",
            "check() { ssh mac-mini uptime; }",
            "function check { ssh mac-mini uptime; }",
            "(cd x; ssh mac-mini uptime)",
            "echo \"$(cat <<'EOF'\nit's :)\nEOF\n)\"; ssh mac-mini uptime",
            "cat <<EOF\nload: \"$(ssh mac-mini uptime)\"\nEOF",
            "bash <<'EOF'\nssh mac-mini uptime\nEOF",
            "bash -euo pipefail <<'EOF'\nssh mac-mini uptime\nEOF",
            "bash -o pipefail <<EOF\nssh mac-mini uptime\nEOF",
            "bash --rcfile setup.sh <<EOF\nssh mac-mini uptime\nEOF",
            "for h in mac-mini dell; do LC_ALL=C ssh $h uptime; done",
            "if true; then A=1 ssh mac-mini uptime; else A=1 ssh dell uptime; fi",
            "time A=1 ssh mac-mini uptime",
            "time -p ssh mac-mini uptime",
            "command -p ssh mac-mini uptime",
            "command ssh mac-mini uptime",
            "echo $((1<<2))\nssh mac-mini uptime",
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
            "ssh -p ${PORT} mac-mini crewdeck-cli tasks",
            "ssh ${HOST} crewdeck-cli tasks",
            "ssh mac-mini timeout -k 5 60 crewdeck-cli tasks",
            "ssh mac-mini \"echo \\`crewdeck-cli tasks\\`\"",
            "echo \"$(ssh mac-mini crewdeck-cli tasks)\"",
            "bash -s <<'EOF'\nssh mac-mini crewdeck-cli tasks\nEOF",
            "bash -euo pipefail <<'EOF'\nssh mac-mini crewdeck-cli tasks\nEOF",
            "bash -o pipefail <<EOF\nssh mac-mini crewdeck-cli tasks\nEOF",
            "sudo bash -euo pipefail <<EOF\nssh mac-mini crewdeck-cli tasks\nEOF",
            "bash -euo pipefail -s now <<EOF\nssh mac-mini crewdeck-cli tasks\nEOF",
            "if true; then A=1 ssh mac-mini crewdeck-cli tasks; fi",
            "if false; then true; else A=1 ssh mac-mini crewdeck-cli tasks; fi",
            "time -p ssh mac-mini crewdeck-cli tasks",
            "command -p ssh mac-mini crewdeck-cli tasks",
            "ssh mac-mini 'for p in 1 2; do PORT=$p crewdeck-cli run; done'",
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
            "ssh dell systemctl status crewdeck",
            "ssh dell sudo systemctl status crewdeck",
            "ssh mac-mini sudo chown -R me /opt/crewdeck",
            "ssh mac-mini timeout 60 git -C work/crewdeck pull",
            "ssh mac-mini 'if command -v crewdeck-cli; then echo yes; fi'",
            "ssh mac-mini command -v crewdeck-cli",
            "ssh mac-mini command -V crewdeck-cli",
            "ssh mac-mini 'ls ${DIR:-/opt/crewdeck}'",
            "ssh mac-mini \"$(crewdeck-cli tasks)\"",
            "ssh mac-mini bash -s <<'EOF'\ncd work\ncrewdeck-cli tasks\nEOF",
            "ssh mac-mini << EOF\ncrewdeck-cli tasks\nEOF",
            "ssh mac-mini bash <<-EOF\n\tcrewdeck-cli tasks\n\tEOF",
            "ssh mac-mini 'cat > notes.md' <<'EOF'\ncrewdeck-cli tasks\nEOF",
            "ssh mac-mini 'cat > notes.md <<EOF\ncrewdeck-cli tasks\nEOF'",
            "ssh mac-mini <<<'crewdeck-cli tasks'",
            "ssh mac-mini <<< 'crewdeck-cli tasks'",
            "ssh mac-mini bash <<<'crewdeck-cli tasks'",
            "ssh mac-mini bash <<< 'crewdeck-cli tasks'",
            "echo 'crewdeck-cli tasks' | ssh mac-mini bash",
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
            "git commit -m 'run `ssh mac-mini crewdeck-cli tasks` there'",
            "git commit -m 'run $(ssh mac-mini crewdeck-cli tasks) there'",
            "git commit -m \"run \\`ssh mac-mini crewdeck-cli tasks\\` there\"",
            "cat > docs/x.md <<'EOF'\nssh mac-mini crewdeck-cli tasks\nEOF",
            "cat > docs/x.md <<EOF\nssh mac-mini crewdeck-cli tasks\nEOF",
            "git commit -m \"$(cat <<'EOF'\ndon't :)\n\nssh mac-mini crewdeck-cli tasks\nEOF\n)\"",
            "make test # ssh mac-mini crewdeck-cli tasks",
            "command -v ssh mac-mini",
            "command -pV ssh mac-mini",
            "bash -euo pipefail notes.sh <<EOF\nssh mac-mini crewdeck-cli tasks\nEOF",
            "bash -c 'cat > notes.md' <<EOF\nssh mac-mini crewdeck-cli tasks\nEOF",
            "sudo apt-get install -y ssh rsync",
            "cat files | xargs grep ssh docs",
            "timeout 60 grep -rn ssh docs",
            "rsync -a ${SRC:-src}/ copy/",
            "rsync -a --exclude={a,b} $(pwd)/ copy/",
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

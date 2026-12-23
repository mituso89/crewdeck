use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CardId, ProjectId};

const MAX_COMMAND_LENGTH: usize = 300;
const WORD_PUNCTUATION: &str = "_-./:=@+,";

const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "dash",
    "ash",
    "ksh",
    "zsh",
    "fish",
    "csh",
    "tcsh",
    "nu",
    "busybox",
    "cmd",
    "powershell",
    "pwsh",
    "wsl",
];
const SHELL_WORDS: &[&str] = &[
    ".", "source", "eval", "exec", "command", "builtin", "time", "coproc", "trap", "alias",
    "unalias", "export", "set", "unset", "cd", "pushd", "popd", "if", "then", "else", "while",
    "until", "for", "do", "case", "function",
];
const PRIVILEGE: &[&str] = &[
    "sudo", "doas", "su", "pkexec", "runas", "gsudo", "chroot", "unshare", "nsenter",
];
const WRAPPERS: &[&str] = &[
    "env", "xargs", "nohup", "setsid", "nice", "ionice", "timeout", "gtimeout", "stdbuf", "watch",
    "parallel", "script", "expect", "start", "strace", "ltrace", "gdb", "lldb", "find", "fd",
    "awk", "gawk", "mawk", "nawk", "sed", "gsed",
];
const NETWORK: &[&str] = &[
    "curl",
    "wget",
    "wget2",
    "aria2c",
    "http",
    "https",
    "xh",
    "nc",
    "ncat",
    "netcat",
    "socat",
    "telnet",
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "ftp",
    "tftp",
    "gh",
    "glab",
    "hub",
    "aws",
    "az",
    "gcloud",
    "gsutil",
    "kubectl",
    "helm",
    "terraform",
    "tofu",
    "pulumi",
    "ansible",
    "ansible-playbook",
    "docker",
    "podman",
    "nerdctl",
];
const REMOTE_PACKAGES: &[&str] = &[
    "npx", "pnpx", "bunx", "uvx", "pipx", "pip", "pip3", "gem", "twine", "flit", "brew", "apt",
    "apt-get", "dnf", "yum", "pacman", "apk", "snap", "flatpak", "winget", "choco", "scoop",
];
const PACKAGE_MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];
const PYTHON_INLINE_MODULES: &[&str] = &["code", "pdb", "timeit", "http", "ensurepip"];
const RUNNERS: &[(&str, &str)] = &[
    ("bundle", "exec"),
    ("uv", "run"),
    ("poetry", "run"),
    ("pipenv", "run"),
    ("pdm", "run"),
    ("hatch", "run"),
    ("rye", "run"),
];
const INTERPRETERS: &[&str] = &[
    "node",
    "nodejs",
    "tsx",
    "ts-node",
    "deno",
    "ruby",
    "perl",
    "php",
    "lua",
    "luajit",
    "tclsh",
    "wish",
    "rscript",
    "r",
    "julia",
    "groovy",
    "scala",
    "elixir",
    "erl",
    "osascript",
    "ghci",
    "irb",
];
const PUBLISHING_WORDS: &[&str] = &[
    "publish",
    "unpublish",
    "deploy",
    "push",
    "release",
    "upload",
    "login",
    "logout",
    "adduser",
    "yank",
    "install",
    "uninstall",
    "add",
    "dlx",
    "upgrade",
    "update",
];
const PUBLISHING_SUBCOMMANDS: &[&str] = &["ci", "i", "exec", "x", "get", "init", "create"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RememberedCommand {
    pub project_id: ProjectId,
    pub command: String,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCommand {
    pub project_id: ProjectId,
    pub command: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AllowAndRemember {
    pub card_id: CardId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandRefusal {
    Empty,
    OuterSpace,
    TooLong,
    Character(char),
    Environment,
    Address(String),
    Program(String),
    InlineCode(String),
    Publishing(String),
}

impl fmt::Display for CommandRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("This command cannot be remembered: ")?;
        match self {
            Self::Empty => f.write_str("it is empty."),
            Self::OuterSpace => f.write_str("it starts or ends with a space."),
            Self::TooLong => write!(f, "it is longer than {MAX_COMMAND_LENGTH} characters."),
            Self::Character(ch) => write!(
                f,
                "it contains {ch:?}. Only plain letters, digits, spaces and {WORD_PUNCTUATION} are accepted, so it can hold no quotes, variables, pipes, redirections or second command."
            ),
            Self::Environment => f.write_str("it sets a variable before the program."),
            Self::Address(address) => write!(f, "{address} is a network address."),
            Self::Program(name) => write!(
                f,
                "{name} can run other commands, reach the network or change more than this project."
            ),
            Self::InlineCode(name) => {
                write!(f, "{name} is accepted only with a script file or a module.")
            }
            Self::Publishing(word) => {
                write!(f, "\"{word}\" can publish, install or fetch packages.")
            }
        }
    }
}

impl std::error::Error for CommandRefusal {}

pub fn check_rememberable(command: &str) -> Result<(), CommandRefusal> {
    if command.trim().is_empty() {
        return Err(CommandRefusal::Empty);
    }
    if let Some(ch) = command.chars().find(|ch| !plain_character(*ch)) {
        return Err(CommandRefusal::Character(ch));
    }
    if command.starts_with(' ') || command.ends_with(' ') {
        return Err(CommandRefusal::OuterSpace);
    }
    if command.len() > MAX_COMMAND_LENGTH {
        return Err(CommandRefusal::TooLong);
    }
    let mut words = command.split_ascii_whitespace();
    let Some(first) = words.next() else {
        return Err(CommandRefusal::Empty);
    };
    if first.contains('=') {
        return Err(CommandRefusal::Environment);
    }
    if let Some(address) = command
        .split_ascii_whitespace()
        .find(|word| word.contains("://"))
    {
        return Err(CommandRefusal::Address(address.to_owned()));
    }
    let arguments = words.collect::<Vec<_>>();
    check_program(&program_name(first), &arguments)
}

fn plain_character(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == ' ' || WORD_PUNCTUATION.contains(ch)
}

fn program_name(word: &str) -> String {
    let name = if word == "." {
        word
    } else {
        word.rsplit('/').next().unwrap_or(word)
    };
    let name = name.to_ascii_lowercase();
    [".exe", ".cmd", ".bat", ".com", ".ps1"]
        .iter()
        .find_map(|extension| name.strip_suffix(extension))
        .map(str::to_owned)
        .unwrap_or(name)
}

fn check_program(name: &str, arguments: &[&str]) -> Result<(), CommandRefusal> {
    let never = [
        SHELLS,
        SHELL_WORDS,
        PRIVILEGE,
        WRAPPERS,
        NETWORK,
        REMOTE_PACKAGES,
    ];
    if name.is_empty() || name == "git" || never.iter().any(|group| group.contains(&name)) {
        return Err(CommandRefusal::Program(name.to_owned()));
    }
    if RUNNERS
        .iter()
        .any(|(runner, subcommand)| *runner == name && arguments.first() == Some(subcommand))
    {
        return match arguments.get(1) {
            Some(inner) if !inner.starts_with('-') => {
                check_program(&program_name(inner), &arguments[2..])
            }
            _ => Err(CommandRefusal::Program(name.to_owned())),
        };
    }
    if is_python(name) {
        return check_python(name, arguments);
    }
    if name == "bun" && arguments.first().is_some_and(|word| word.starts_with('-'))
        || name == "go" && arguments.iter().any(|word| word.contains('@'))
    {
        return Err(CommandRefusal::InlineCode(name.to_owned()));
    }
    if INTERPRETERS.contains(&name) {
        check_script_argument(name, arguments)?;
    }
    if PACKAGE_MANAGERS.contains(&name) && arguments.is_empty() {
        return Err(CommandRefusal::Publishing(name.to_owned()));
    }
    let subcommand = arguments
        .first()
        .filter(|word| PUBLISHING_SUBCOMMANDS.contains(&word.to_ascii_lowercase().as_str()));
    let anywhere = arguments.iter().find(|word| {
        word.split(':')
            .any(|part| PUBLISHING_WORDS.contains(&part.to_ascii_lowercase().as_str()))
    });
    match subcommand.or(anywhere) {
        Some(word) => Err(CommandRefusal::Publishing((*word).to_owned())),
        None => Ok(()),
    }
}

fn is_python(name: &str) -> bool {
    ["python", "pypy"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|version| version.chars().all(|ch| ch.is_ascii_digit() || ch == '.'))
    }) || name == "py"
}

fn check_python(name: &str, arguments: &[&str]) -> Result<(), CommandRefusal> {
    if arguments.first() != Some(&"-m") {
        return check_script_argument(name, arguments);
    }
    let Some((module, rest)) = arguments[1..].split_first() else {
        return Err(CommandRefusal::InlineCode(name.to_owned()));
    };
    let package = module
        .split('.')
        .next()
        .unwrap_or(module)
        .to_ascii_lowercase();
    if module.starts_with('-') || PYTHON_INLINE_MODULES.contains(&package.as_str()) {
        return Err(CommandRefusal::InlineCode(name.to_owned()));
    }
    check_program(&package, rest)
}

fn check_script_argument(name: &str, arguments: &[&str]) -> Result<(), CommandRefusal> {
    let allowed = match arguments {
        ["--test", files @ ..] if matches!(name, "node" | "nodejs") => {
            files.iter().all(|file| !file.starts_with('-'))
        }
        ["test" | "lint" | "check" | "fmt", ..] if name == "deno" => true,
        [] => false,
        [script, ..] => name != "deno" && !script.starts_with('-') && !script.contains(':'),
    };
    if allowed {
        Ok(())
    } else {
        Err(CommandRefusal::InlineCode(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::{CommandRefusal, check_rememberable};

    #[test]
    fn plain_project_commands_can_be_remembered() {
        for command in [
            "npm test",
            "npm run lint",
            "npm run build:prod",
            "pnpm --filter @scope/app test",
            "yarn lint",
            "cargo test --locked",
            "cargo clippy --locked --all-targets -- -D warnings",
            "cargo build --release",
            "make check",
            "./gradlew :app:test",
            "./scripts/test.sh",
            "python -m pytest -x tests/unit",
            "python3.12 tests/run.py",
            "node --test tests/a.test.js",
            "node scripts/check.mjs",
            "go test ./...",
            "deno test",
            "cargo test  spaced",
            "bundle exec rspec",
            "uv run pytest -x",
            "poetry run python -m pytest",
            "bun test",
            "go run ./cmd/check",
        ] {
            assert_eq!(check_rememberable(command), Ok(()), "{command}");
        }
    }

    #[test]
    fn shell_syntax_is_never_rememberable() {
        for command in [
            "npm test; rm x",
            "npm test;",
            "npm test && npm run lint",
            "npm test || true",
            "npm test | tee log",
            "npm test > log",
            "npm test 2>&1",
            "npm test < input",
            "npm test &",
            "npm test $(id)",
            "npm test `id`",
            "npm test $HOME",
            "npm test ${HOME}",
            "npm test %USERPROFILE%",
            "cat <<EOF",
            "npm test\nid",
            "npm test\r",
            "npm\ttest",
            "npm test 'a'",
            "npm test \"a\"",
            "npm test \\",
            "npm test *",
            "npm test ~/x",
            "npm test {a}",
            "npm test # note",
            "! npm test",
            "(npm test)",
        ] {
            assert!(
                matches!(
                    check_rememberable(command),
                    Err(CommandRefusal::Character(_))
                ),
                "{command:?}"
            );
        }
    }

    #[test]
    fn look_alike_and_invisible_characters_are_never_rememberable() {
        for command in [
            "c\u{430}rgo test",
            "cargo\u{a0}test",
            "cargo test\u{200b}",
            "cargo \u{202e}test",
            "cargo test \u{2013}-locked",
        ] {
            assert!(
                matches!(
                    check_rememberable(command),
                    Err(CommandRefusal::Character(_))
                ),
                "{command:?}"
            );
        }
    }

    #[test]
    fn empty_padded_and_very_long_commands_are_refused() {
        assert_eq!(check_rememberable(""), Err(CommandRefusal::Empty));
        assert_eq!(check_rememberable("  "), Err(CommandRefusal::Empty));
        assert_eq!(
            check_rememberable(" npm test"),
            Err(CommandRefusal::OuterSpace)
        );
        assert_eq!(
            check_rememberable("npm test "),
            Err(CommandRefusal::OuterSpace)
        );
        assert_eq!(
            check_rememberable(&"a".repeat(301)),
            Err(CommandRefusal::TooLong)
        );
    }

    #[test]
    fn a_variable_before_the_program_is_refused() {
        assert_eq!(
            check_rememberable("CI=1 npm test"),
            Err(CommandRefusal::Environment)
        );
    }

    #[test]
    fn programs_that_run_other_commands_or_leave_the_project_are_refused() {
        for command in [
            "bash script.sh",
            "/bin/sh script.sh",
            "BASH.exe script.sh",
            "pwsh -File a.ps1",
            "env npm test",
            "xargs npm test",
            "timeout 5 npm test",
            "find . -delete",
            "sudo npm test",
            "doas npm test",
            "git push",
            "git status",
            "/usr/bin/git push origin main",
            "curl example.invalid",
            "uv run curl example.invalid",
            "uv run --with x pytest",
            "bundle exec bash x.sh",
            "ssh host",
            "gh pr create",
            "docker run x",
            "npx eslint .",
            "pip install x",
            "python -m pip download x",
            "source env.sh",
            ". env.sh",
            "eval x",
            "cd sub",
        ] {
            assert!(
                matches!(check_rememberable(command), Err(CommandRefusal::Program(_))),
                "{command}: {:?}",
                check_rememberable(command)
            );
        }
    }

    #[test]
    fn interpreters_are_refused_without_a_script_or_module() {
        for command in [
            "python",
            "python -c pass",
            "python3 -Bc pass",
            "python -",
            "python -m",
            "python -m timeit pass",
            "node",
            "node -e x",
            "node -pe x",
            "node --eval=x",
            "node --import=data:text/javascript,x a.js",
            "node --test --import=x",
            "ruby -e x",
            "perl -e x",
            "deno eval x",
            "deno run x.ts",
            "uv run python -c pass",
            "bun -e x",
            "go run example.invalid/x@latest",
        ] {
            assert!(
                matches!(
                    check_rememberable(command),
                    Err(CommandRefusal::InlineCode(_))
                ),
                "{command}: {:?}",
                check_rememberable(command)
            );
        }
    }

    #[test]
    fn network_addresses_are_refused_anywhere() {
        for command in [
            "deno test https://example.invalid/x.ts",
            "make test URL=http://example.invalid",
            "https://example.invalid/tool",
        ] {
            assert!(
                matches!(check_rememberable(command), Err(CommandRefusal::Address(_))),
                "{command}: {:?}",
                check_rememberable(command)
            );
        }
    }

    #[test]
    fn publishing_and_installing_are_refused() {
        for command in [
            "npm publish",
            "npm --silent publish",
            "npm run deploy",
            "npm run publish:beta",
            "npm run release",
            "npm install",
            "npm ci",
            "npm i left-pad",
            "npm exec x",
            "pnpm dlx x",
            "yarn",
            "yarn add x",
            "cargo publish",
            "cargo install x",
            "cargo login",
            "go get x",
            "./gradlew :app:publish",
            "mvn deploy",
            "poetry PUBLISH",
        ] {
            assert!(
                matches!(
                    check_rememberable(command),
                    Err(CommandRefusal::Publishing(_))
                ),
                "{command}: {:?}",
                check_rememberable(command)
            );
        }
    }
}

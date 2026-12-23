use std::fmt;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CardId, ProjectId, is_env_file_name, is_package_credential_file_name};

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
    "env",
    "xargs",
    "nohup",
    "setsid",
    "nice",
    "ionice",
    "timeout",
    "gtimeout",
    "stdbuf",
    "watch",
    "parallel",
    "script",
    "expect",
    "start",
    "strace",
    "ltrace",
    "gdb",
    "lldb",
    "find",
    "fd",
    "awk",
    "gawk",
    "mawk",
    "nawk",
    "sed",
    "gsed",
    "cross-env",
    "cross-env-shell",
    "dotenv",
    "dotenvx",
    "dotenv-cli",
    "env-cmd",
    "direnv",
    "concurrently",
    "npm-run-all",
    "run-s",
    "run-p",
    "nodemon",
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
const DEPENDENCY_FOLDERS: &[&str] = &["node_modules", "venv", "env", "vendor"];
const PYTHON_MODULES: &[&str] = &["pytest", "mypy", "ruff", "black", "flake8"];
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
    "ipython",
    "bpython",
    "ptpython",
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

#[derive(Clone, Copy)]
enum Operands {
    None,
    Files,
    Local,
    Targets,
    Script,
    ScriptOnly,
    Tasks,
}

struct Options {
    flags: &'static [&'static str],
    valued: &'static [&'static str],
}

struct Form {
    programs: &'static [&'static str],
    words: &'static [&'static str],
    options: Options,
    passed: Options,
    operands: Operands,
}

const NO_OPTIONS: Options = Options {
    flags: &[],
    valued: &[],
};
const CARGO_OPTIONS: Options = Options {
    flags: &[
        "--locked",
        "--offline",
        "--frozen",
        "--workspace",
        "--all",
        "--all-targets",
        "--all-features",
        "--no-default-features",
        "--lib",
        "--bins",
        "--tests",
        "--examples",
        "--benches",
        "--doc",
        "--release",
        "--no-run",
        "--no-fail-fast",
        "--keep-going",
        "--verbose",
        "-v",
        "--quiet",
        "-q",
    ],
    valued: &[
        "--package",
        "-p",
        "--exclude",
        "--features",
        "-F",
        "--bin",
        "--test",
        "--example",
        "--bench",
        "--profile",
        "--jobs",
        "-j",
    ],
};
const TEST_BINARY_OPTIONS: Options = Options {
    flags: &[
        "--nocapture",
        "--ignored",
        "--include-ignored",
        "--exact",
        "--show-output",
    ],
    valued: &["--test-threads", "--skip"],
};
const LINT_LEVEL_OPTIONS: Options = Options {
    flags: &[],
    valued: &["-D", "-W", "-A", "-F"],
};
const GO_OPTIONS: Options = Options {
    flags: &["-v", "-race", "-short", "-cover", "-failfast"],
    valued: &["-run", "-count", "-timeout", "-p"],
};
const PYTEST_OPTIONS: Options = Options {
    flags: &[
        "-x",
        "--exitfirst",
        "-v",
        "-vv",
        "--verbose",
        "-q",
        "--quiet",
        "-s",
        "--lf",
        "--ff",
    ],
    valued: &["-k", "-m", "-n", "--maxfail", "--tb"],
};
const UNITTEST_OPTIONS: Options = Options {
    flags: &["-v", "-q", "-f", "-b"],
    valued: &["-k"],
};
const TSC_OPTIONS: Options = Options {
    flags: &["--noEmit", "--strict", "-b", "--build"],
    valued: &[],
};
const ESLINT_OPTIONS: Options = Options {
    flags: &["--quiet"],
    valued: &["--max-warnings"],
};
const JEST_OPTIONS: Options = Options {
    flags: &["--ci", "--runInBand", "--coverage"],
    valued: &[],
};
const VITEST_OPTIONS: Options = Options {
    flags: &["--coverage"],
    valued: &[],
};
const STRICT_OPTION: Options = Options {
    flags: &["--strict"],
    valued: &[],
};
const DOTNET_OPTIONS: Options = Options {
    flags: &["--no-restore", "--no-build"],
    valued: &["--configuration", "-c"],
};

const fn form(
    programs: &'static [&'static str],
    words: &'static [&'static str],
    options: Options,
    operands: Operands,
) -> Form {
    Form {
        programs,
        words,
        options,
        passed: NO_OPTIONS,
        operands,
    }
}

const fn passing(form: Form, passed: Options) -> Form {
    Form { passed, ..form }
}

const FORMS: &[Form] = &[
    passing(
        form(&["cargo"], &["test"], CARGO_OPTIONS, Operands::Files),
        TEST_BINARY_OPTIONS,
    ),
    passing(
        form(&["cargo"], &["clippy"], CARGO_OPTIONS, Operands::None),
        LINT_LEVEL_OPTIONS,
    ),
    form(&["cargo"], &["check"], CARGO_OPTIONS, Operands::None),
    form(&["cargo"], &["build"], CARGO_OPTIONS, Operands::None),
    form(&["cargo"], &["fmt", "--check"], NO_OPTIONS, Operands::None),
    form(
        &["cargo"],
        &["fmt", "--all", "--check"],
        NO_OPTIONS,
        Operands::None,
    ),
    form(
        &["make", "just", "rake"],
        &[],
        NO_OPTIONS,
        Operands::Targets,
    ),
    form(
        &["npm", "pnpm", "yarn", "bun"],
        &["test"],
        NO_OPTIONS,
        Operands::Files,
    ),
    form(&["npm", "pnpm"], &["run"], NO_OPTIONS, Operands::Script),
    form(&["yarn"], &["run"], NO_OPTIONS, Operands::ScriptOnly),
    form(&["go"], &["test"], GO_OPTIONS, Operands::Local),
    form(&["go"], &["vet"], NO_OPTIONS, Operands::Local),
    form(&["go"], &["build"], NO_OPTIONS, Operands::Local),
    form(&["deno"], &["test"], NO_OPTIONS, Operands::Local),
    form(&["deno"], &["lint"], NO_OPTIONS, Operands::Local),
    form(&["deno"], &["check"], NO_OPTIONS, Operands::Local),
    form(&["deno"], &["fmt", "--check"], NO_OPTIONS, Operands::Local),
    form(&["node"], &["--test"], NO_OPTIONS, Operands::Files),
    form(&["pytest"], &[], PYTEST_OPTIONS, Operands::Files),
    form(
        &["python"],
        &["-m", "unittest"],
        UNITTEST_OPTIONS,
        Operands::Files,
    ),
    form(&["mypy"], &[], STRICT_OPTION, Operands::Files),
    form(&["ruff"], &["check"], NO_OPTIONS, Operands::Files),
    form(
        &["ruff"],
        &["format", "--check"],
        NO_OPTIONS,
        Operands::Files,
    ),
    form(
        &["black", "prettier"],
        &["--check"],
        NO_OPTIONS,
        Operands::Files,
    ),
    form(
        &["flake8", "rspec", "rubocop"],
        &[],
        NO_OPTIONS,
        Operands::Files,
    ),
    form(&["tsc"], &[], TSC_OPTIONS, Operands::None),
    form(&["eslint"], &[], ESLINT_OPTIONS, Operands::Files),
    form(&["jest"], &[], JEST_OPTIONS, Operands::Files),
    form(&["vitest"], &["run"], VITEST_OPTIONS, Operands::Files),
    form(&["gradle", "gradlew"], &[], NO_OPTIONS, Operands::Tasks),
    form(&["mvn", "mvnw"], &["test"], NO_OPTIONS, Operands::None),
    form(&["mvn", "mvnw"], &["verify"], NO_OPTIONS, Operands::None),
    form(&["mvn", "mvnw"], &["compile"], NO_OPTIONS, Operands::None),
    form(&["mvn", "mvnw"], &["package"], NO_OPTIONS, Operands::None),
    form(&["dotnet"], &["test"], DOTNET_OPTIONS, Operands::Files),
    form(&["dotnet"], &["build"], DOTNET_OPTIONS, Operands::Files),
];
const GRADLE_TASKS: &[&str] = &["test", "check", "lint", "build", "assemble", "classes"];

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
    Path(String),
    Program(String),
    Unrecognised(String),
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
            Self::Path(word) => write!(
                f,
                "{word} points outside this project or names a credential file."
            ),
            Self::Unrecognised(name) => write!(
                f,
                "{name} is not used here in a form crewdeck knows as a test, lint, format check, type check or build."
            ),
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
    if let Some(word) = command
        .split_ascii_whitespace()
        .find(|word| path_parts(word).any(leaves_project_or_names_credentials))
    {
        return Err(CommandRefusal::Path(word.to_owned()));
    }
    let arguments = words.collect::<Vec<_>>();
    check_program(first, &arguments)
}

pub fn command_path_parts(command: &str) -> impl Iterator<Item = &str> {
    command.split_ascii_whitespace().flat_map(path_parts)
}

fn path_parts(word: &str) -> impl Iterator<Item = &str> {
    let glued = word
        .strip_prefix('-')
        .filter(|rest| !rest.starts_with('-'))
        .and_then(|rest| rest.get(1..));
    word.split(['=', ':'])
        .chain(word.split(['=', ':', ',', '@']))
        .chain(glued)
        .filter(|part| !part.is_empty())
}

fn leaves_project_or_names_credentials(part: &str) -> bool {
    let path = Path::new(part);
    part.starts_with('/')
        || part.split('/').any(|component| component == "..")
        || is_env_file_name(path)
        || is_package_credential_file_name(path)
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

fn check_program(word: &str, arguments: &[&str]) -> Result<(), CommandRefusal> {
    let in_project = word.contains('/');
    let base = program_name(word);
    let name = if is_python(&base) {
        "python"
    } else if in_project {
        base.as_str()
    } else {
        word
    };
    if base.is_empty() || is_launcher(&base) {
        return Err(CommandRefusal::Program(word.to_owned()));
    }
    let runner = RUNNERS.iter().find(|(runner, _)| *runner == name);
    if let (Some((_, subcommand)), [first, inner, rest @ ..]) = (runner, arguments)
        && first == subcommand
    {
        return check_program(inner, rest);
    }
    if let ("python", ["-m", module, rest @ ..]) = (name, arguments)
        && PYTHON_MODULES.contains(module)
    {
        return check_program(module, rest);
    }
    let mut forms = FORMS
        .iter()
        .filter(|form| form.programs.contains(&name))
        .peekable();
    let project_script = is_project_path(word)
        && forms.peek().is_none()
        && runner.is_none()
        && name != "python"
        && !is_interpreter(&base);
    if forms.any(|form| form.accepts(arguments)) {
        return Ok(());
    }
    let subcommand = arguments
        .first()
        .filter(|word| PUBLISHING_SUBCOMMANDS.contains(&word.to_ascii_lowercase().as_str()));
    let publishing = subcommand
        .or_else(|| {
            arguments
                .iter()
                .find(|word| (project_script || !word.starts_with('-')) && names_publishing(word))
        })
        .copied()
        .or_else(|| (project_script && names_publishing(&base)).then_some(word));
    match publishing {
        Some(word) => Err(CommandRefusal::Publishing(word.to_owned())),
        None if project_script => Ok(()),
        None => Err(CommandRefusal::Unrecognised(word.to_owned())),
    }
}

fn is_project_path(word: &str) -> bool {
    let path = word.strip_prefix("./").unwrap_or(word);
    word.contains('/')
        && !word.starts_with('-')
        && !path.split('/').any(|component| {
            component.starts_with('.')
                || DEPENDENCY_FOLDERS.contains(&component.to_ascii_lowercase().as_str())
        })
}

fn is_launcher(name: &str) -> bool {
    let never = [
        &["git"],
        SHELLS,
        SHELL_WORDS,
        PRIVILEGE,
        WRAPPERS,
        NETWORK,
        REMOTE_PACKAGES,
    ];
    never
        .iter()
        .any(|group| group.contains(&name) || group.contains(&unversioned(name)))
}

fn is_interpreter(name: &str) -> bool {
    is_python(name) || INTERPRETERS.contains(&unversioned(name))
}

fn unversioned(name: &str) -> &str {
    name.trim_end_matches(|ch: char| ch.is_ascii_digit() || ch == '.')
}

fn names_publishing(name: &str) -> bool {
    let mut spaced = String::new();
    let mut after_lowercase = false;
    for ch in name.chars() {
        if after_lowercase && ch.is_ascii_uppercase() {
            spaced.push('-');
        }
        after_lowercase = ch.is_ascii_lowercase();
        spaced.push(ch.to_ascii_lowercase());
    }
    spaced
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '/')
        .any(|part| PUBLISHING_WORDS.contains(&part))
}

fn names_a_target(word: &str) -> bool {
    let name = program_name(word);
    !word.contains('/') && !is_launcher(&name) && !is_interpreter(&name)
}

impl Form {
    fn accepts(&self, arguments: &[&str]) -> bool {
        let Some(rest) = arguments.strip_prefix(self.words) else {
            return false;
        };
        let (own, passed) = match rest.iter().position(|word| *word == "--") {
            Some(index) => (&rest[..index], &rest[index + 1..]),
            None => (rest, &rest[rest.len()..]),
        };
        let mut operands = Vec::new();
        self.options.read(own, &mut operands)
            && self.passed.read(passed, &mut operands)
            && self.operands.accept(&operands)
    }
}

impl Options {
    fn read<'a>(&self, words: &[&'a str], operands: &mut Vec<&'a str>) -> bool {
        let mut words = words.iter().copied();
        while let Some(word) = words.next() {
            if !word.starts_with('-') {
                operands.push(word);
                continue;
            }
            if self.flags.contains(&word) {
                continue;
            }
            let (flag, value) = match word.split_once('=') {
                Some((flag, value)) => (flag, Some(value)),
                None => (word, words.next()),
            };
            if !self.valued.contains(&flag) || !value.is_some_and(plain_value) {
                return false;
            }
        }
        true
    }
}

impl Operands {
    fn accept(self, operands: &[&str]) -> bool {
        operands.iter().all(|word| plain_value(word))
            && match self {
                Self::None => operands.is_empty(),
                Self::Files => true,
                Self::Local => operands
                    .iter()
                    .all(|word| *word == "." || word.starts_with("./")),
                Self::Targets => {
                    !operands.is_empty()
                        && operands
                            .iter()
                            .all(|name| names_a_target(name) && !names_publishing(name))
                }
                Self::Script => {
                    operands.first().is_some_and(|name| names_a_target(name))
                        && !operands.iter().any(|word| names_publishing(word))
                }
                Self::ScriptOnly => operands.len() == 1 && Self::Script.accept(operands),
                Self::Tasks => {
                    !operands.is_empty()
                        && operands.iter().all(|word| {
                            word.rsplit(':')
                                .next()
                                .is_some_and(|task| GRADLE_TASKS.contains(&task))
                        })
                }
            }
    }
}

fn plain_value(word: &str) -> bool {
    !word.is_empty() && !word.starts_with(['-', '@']) && !word.contains('=')
}

fn is_python(name: &str) -> bool {
    ["python", "pypy"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|version| version.chars().all(|ch| ch.is_ascii_digit() || ch == '.'))
    }) || name == "py"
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
            "cargo test --locked",
            "cargo clippy --locked --all-targets -- -D warnings",
            "cargo build --release",
            "cargo build --profile release",
            "cargo test login",
            "cargo test -- --skip upload",
            "dotnet build -c Release",
            "dotnet test --configuration Release",
            "dotnet build --configuration=Release",
            "pytest -k upload",
            "npm test login",
            "npm run lint -- src/upload.ts",
            "scripts/check-all.sh --fast",
            ".venv/bin/pytest -x",
            ".venv/bin/python -m pytest",
            "make test",
            "make lint",
            "make build",
            "cargo test -p crewdeck-types some_test -- --nocapture --test-threads=1",
            "cargo fmt --check",
            "npm run lint -- src/a.ts",
            "pnpm run typecheck",
            "yarn run test",
            "pytest tests/test_a.py::test_one --maxfail=1",
            "python -m unittest discover",
            "node_modules/.bin/eslint src",
            "tsc --noEmit",
            "mvn verify",
            "./gradlew :app:test",
            "./scripts/test.sh",
            "python -m pytest -x tests/unit",
            "node --test tests/a.test.js",
            "go test ./...",
            "deno test",
            "cargo test  spaced",
            "bundle exec rspec",
            "uv run pytest -x",
            "poetry run python -m pytest",
            "bun test",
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
            "BASH.exe script.sh",
            "pwsh -File a.ps1",
            "env npm test",
            "xargs npm test",
            "node_modules/.bin/cross-env curl example.com",
            "node_modules/.bin/cross-env bash x.sh",
            "node_modules/.bin/dotenv printenv",
            ".venv/bin/pip3.11 download x",
            "tools/pip3.11 download x",
            "timeout 5 npm test",
            "find . -delete",
            "sudo npm test",
            "doas npm test",
            "git push",
            "git status",
            "curl example.invalid",
            "uv run curl example.invalid",
            "bundle exec bash x.sh",
            "ssh host",
            "gh pr create",
            "docker run x",
            "npx eslint .",
            "pip install x",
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
    fn paths_outside_the_project_and_credential_files_are_refused() {
        for command in [
            "/bin/sh script.sh",
            "/usr/bin/make test",
            "../other/test.sh",
            "./scripts/../../test.sh",
            "rm -rf /home/u/other",
            "cp -r /home/u/x .",
            "cat .npmrc",
            "cat .env",
            "pytest /home/u/other",
            "pytest ../other",
            "pytest sub/..",
            "pytest --rootdir=/home/u/other",
            "pytest --rootdir=../other",
            "./scripts/test.sh --config=../other",
            "./scripts/test.sh -C/home/u/other",
            "./scripts/test.sh -I../other",
            "./scripts/test.sh @/home/u/args",
            "./scripts/test.sh a,../b",
            "./scripts/test.sh --file=config/.npmrc",
            "./scripts/test.sh .env.local",
            "./scripts/test.sh C:/other",
        ] {
            assert!(
                matches!(check_rememberable(command), Err(CommandRefusal::Path(_))),
                "{command}: {:?}",
                check_rememberable(command)
            );
        }
    }

    #[test]
    fn programs_and_forms_that_are_not_listed_are_refused() {
        for command in [
            "rm -rf sub",
            "cp a b",
            "mv a b",
            "cat notes.txt",
            "printenv",
            "grep -r TOKEN .",
            "rg TOKEN",
            "tar cf x.tar .",
            "dd if=a of=b",
            "chmod 777 a",
            "unknown-tool test",
            "make",
            "make -C sub test",
            "make env",
            "make test sub/x",
            "npm run node a.js",
            "npm run bash x.sh",
            "npm run cross-env bash x.sh",
            "pnpm run dotenv printenv",
            "yarn run cross-env bash x.sh",
            "yarn run dotenv printenv",
            "yarn run unknown-wrapper bash x.sh",
            "yarn run ts-node a.ts",
            "node_modules/.bin/unknown-wrapper bash x.sh",
            "./node_modules/.bin/unknown-wrapper bash x.sh",
            "ui/node_modules/tool/cli.js",
            ".venv/bin/ipython -c pass",
            ".venv/bin/tool",
            "venv/bin/tool",
            "vendor/bin/tool",
            ".tools/run.sh",
            "tools/ruby3.2 -e x",
            "make -f other.mk test",
            "make test SHELL=./x",
            "just sub/test",
            "npm run",
            "npm run env",
            "npm t",
            "npm it",
            "npm --silent test",
            "npm --silent ci",
            "npm --silent exec x",
            "npm --prefix ui i left-pad",
            "pnpm -r exec curl example.com",
            "uv --quiet run curl example.com",
            "npm --prefix ui test",
            "npm test --prefix ui",
            "npm test --script-shell=./x",
            "npm test -- --config other.js",
            "pnpm --filter app test",
            "pnpm -r test",
            "yarn",
            "yarn --frozen-lockfile",
            "yarn lint",
            "bun run ls",
            "cargo",
            "cargo run",
            "cargo t",
            "cargo --config x.toml test",
            "cargo test --config x.toml",
            "cargo test --manifest-path sub/Cargo.toml",
            "cargo test --manifest-path=sub/Cargo.toml",
            "cargo build --target-dir sub",
            "cargo clippy -- -C linker=x",
            "cargo clippy -- @args",
            "cargo test -p",
            "cargo test --locked=x",
            "cargo fmt",
            "go run ./cmd/check",
            "go test -exec ./x ./...",
            "go test -C sub ./...",
            "go test example.invalid/x@latest",
            "pytest -c other.ini",
            "pytest -p plugin",
            "pytest @args.txt",
            "eslint --config other.js .",
            "eslint --fix .",
            "ruff check --fix .",
            "tsc -p other.json",
            "deno check jsr:x",
            "./gradlew run",
            "./gradlew -I x.gradle test",
            "./node_modules/.bin/npm --prefix ui test",
            "mvn exec:java",
            "mvn -f sub test",
            "uv sync",
            "./uv sync",
            "uv --quiet run pytest",
            "uv --offline run python script.py",
            "uv tool run x",
            "uv run",
            "uv run cat notes.txt",
            "uv run --with y pytest",
            "python -m pip list",
            "python tests/run.py",
            "node scripts/check.mjs",
        ] {
            assert!(
                matches!(
                    check_rememberable(command),
                    Err(CommandRefusal::Unrecognised(_))
                ),
                "{command}: {:?}",
                check_rememberable(command)
            );
        }
    }

    #[test]
    fn interpreters_are_refused_with_inline_or_remote_code() {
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
                    Err(CommandRefusal::Unrecognised(_))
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
            "npm run deploy-staging",
            "npm run release-all",
            "npm run deployProd",
            "npm run cli publish",
            "yarn run release",
            "make deploy",
            "make deploy-prod",
            "make publish_docs",
            "make test deploy.prod",
            "rake release",
            "./scripts/deploy.sh",
            "./scripts/publish.sh",
            "./scripts/release.sh",
            "scripts/prod-deploy.sh",
            "./scripts/run.sh deploy",
            "./scripts/run.sh --publish",
            "npm clean-install",
            "npm install-test",
            "npm run publish:beta",
            "npm run release",
            "npm install",
            "npm ci",
            "npm i left-pad",
            "npm exec x",
            "./node_modules/.bin/npm ci",
            "pnpm dlx x",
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

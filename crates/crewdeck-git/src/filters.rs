use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use crate::guard::{
    Setting, Settings, plain, quoted, relative_words, shown, started_as_project, started_in,
};
use crate::process::argv;
use crate::{Error, Git, Result, git_path};

const NAME_ONLY_OPTIONS: [&str; 6] = [
    "--assume-filename",
    "--stdin-display-name",
    "--stdin-file-path",
    "--stdin-filename",
    "--stdin-filepath",
    "--stdin-path",
];
const TOP_FOLDERS: [&str; 4] = ["$PWD/", "${PWD}/", "$(pwd)/", "--show-toplevel)/"];
const SCRIPT_LIMIT: u64 = 256 * 1024;
const FILE_LIMIT: usize = 2_000;
const FILES_AT_ONCE: usize = 200;

const VIEW: &str = r#"crewdeck_name=%f
crewdeck_from=@PROJECT@
command -v cmp >/dev/null || { echo 'crewdeck needs the program cmp for this Git filter' >&2; exit 1; }
crewdeck_at=$(mktemp -d @PRIVATE@/crewdeck-filter-XXXXXX) || exit 1
trap 'rm -rf "$crewdeck_at"' EXIT
cat >"$crewdeck_at/in" && mkdir "$crewdeck_at/view" && cd "$crewdeck_at/view" || exit 1
crewdeck_folder=
crewdeck_rest=$crewdeck_name
while :; do
if [ -d "$crewdeck_from/$crewdeck_folder" ]; then
find "$crewdeck_from/$crewdeck_folder" -mindepth 1 -maxdepth 1 ! -name .git -exec sh -c 'ln -s "$@" .' sh {} + || exit 1
fi
case $crewdeck_rest in */*) ;; *) break ;; esac
crewdeck_next=${crewdeck_rest%%%%/*}
crewdeck_rest=${crewdeck_rest#*/}
rm -f "./$crewdeck_next"
mkdir "./$crewdeck_next" && cd "./$crewdeck_next" || exit 1
crewdeck_folder=$crewdeck_folder$crewdeck_next/
done
rm -f "./$crewdeck_rest"
cd "$crewdeck_at/view" || exit 1
GIT_WORK_TREE=$crewdeck_at/view
export GIT_WORK_TREE
crewdeck_run() {
@FILE@
(
set --
@COMMAND@
) <"$1"
}
crewdeck_run "$crewdeck_at/in" >"$crewdeck_at/out"
crewdeck_status=$?
if [ "$crewdeck_status" -ne 0 ]; then
@FAILED@
fi
@CHECK@
cat "$crewdeck_at/out""#;
const PLACE_FILE: &str = r#"rm -f "./$crewdeck_name"
cp "$1" "./$crewdeck_name" || exit 1"#;
const CHECK: &str = r#"crewdeck_ignored() {
crewdeck_run "$crewdeck_at/other" >"$crewdeck_at/second" 2>/dev/null && cmp -s "$crewdeck_at/out" "$crewdeck_at/second"
}
if [ -f "$crewdeck_from/$crewdeck_name" ] && ! cmp -s "$crewdeck_at/in" "$crewdeck_from/$crewdeck_name"; then
: >"$crewdeck_at/other"
if crewdeck_ignored; then
echo crewdeck >"$crewdeck_at/other"
if crewdeck_ignored; then
@REFUSED@
fi
fi
fi"#;
const EMPTY_FOLDER: &str = r#"crewdeck_at=$(mktemp -d @PRIVATE@/crewdeck-filter-XXXXXX) || exit 1
trap 'rm -rf "$crewdeck_at"' EXIT
cd "$crewdeck_at" || exit 1
GIT_WORK_TREE=$crewdeck_at
export GIT_WORK_TREE
(
@COMMAND@
)
crewdeck_status=$?
if [ "$crewdeck_status" -ne 0 ]; then
echo 'the Git filter @NAME@ failed; crewdeck starts a long-running filter in an empty folder, so it can only use what Git sends to it' >&2
fi
exit "$crewdeck_status""#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    Compare,
    Write,
}

pub(crate) struct Folders<'a> {
    pub(crate) project: &'a Path,
    pub(crate) task: &'a Path,
    pub(crate) private: &'a Path,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Filter {
    pub(crate) name: String,
    clean: String,
    smudge: String,
    process: String,
    required: bool,
    set_by_task: bool,
}

impl Filter {
    pub(crate) fn all(configured: &[Setting]) -> Vec<Self> {
        let mut filters = Vec::<Self>::new();
        for setting in configured {
            let Some((name, key)) = filter_key(&setting.key) else {
                continue;
            };
            let index = filters
                .iter()
                .position(|filter| filter.name == name)
                .unwrap_or_else(|| {
                    filters.push(Self {
                        name: name.to_owned(),
                        ..Self::default()
                    });
                    filters.len() - 1
                });
            let filter = &mut filters[index];
            if setting.of_task {
                let outside = configured
                    .iter()
                    .rfind(|other| !other.of_task && other.key == setting.key);
                filter.set_by_task |= outside.is_none_or(|other| other.value != setting.value);
                continue;
            }
            match key {
                "clean" => filter.clean.clone_from(&setting.value),
                "smudge" => filter.smudge.clone_from(&setting.value),
                "process" => filter.process.clone_from(&setting.value),
                "required" => {
                    filter.required = matches!(
                        setting.value.to_ascii_lowercase().as_str(),
                        "true" | "yes" | "on" | "1"
                    );
                }
                _ => {}
            }
        }
        if configured
            .iter()
            .any(|setting| setting.of_task && setting.key.starts_with("lfs."))
        {
            for filter in &mut filters {
                filter.set_by_task |= [&filter.clean, &filter.smudge, &filter.process]
                    .into_iter()
                    .any(|command| is_git_lfs(command));
            }
        }
        filters
    }

    fn command(&self, wanted: Use) -> &str {
        match wanted {
            _ if !self.process.trim().is_empty() => &self.process,
            Use::Compare => &self.clean,
            Use::Write => &self.smudge,
        }
    }

    pub(crate) fn problem(&self, folders: &Folders<'_>, wanted: Use) -> Result<Option<String>> {
        if self.set_by_task {
            return Ok(Some(
                "the task's own Git settings change it, and crewdeck starts no program from there"
                    .to_owned(),
            ));
        }
        let command = self.command(wanted);
        if command.trim().is_empty() || is_git_lfs(command) {
            return Ok(None);
        }
        let different = different_files(command, folders)?;
        if !different.is_empty() {
            return Ok(Some(format!(
                "the task folder and the project folder have different versions of `{}`, which it uses, and crewdeck only starts the version in the project folder",
                different.join("`, `")
            )));
        }
        let unsafe_form = if command == self.process {
            !works_from_an_empty_folder(command, folders.project)
        } else {
            has_name(command)
                && !needs_only_the_name(command)
                && (cfg!(windows) || !follows_the_name(command))
        };
        Ok(unsafe_form.then(|| {
            "crewdeck cannot make sure that its command reads the file of the task folder"
                .to_owned()
        }))
    }

    pub(crate) fn settings(&self, folders: &Folders<'_>) -> Result<Settings> {
        let key = |setting: &str| format!("filter.{}.{setting}", self.name);
        let mut settings = Settings::new();
        let mut must_succeed = false;
        for (setting, command, wanted) in [
            ("clean", &self.clean, Use::Compare),
            ("smudge", &self.smudge, Use::Write),
        ] {
            let started = if let Some(problem) = self.problem(folders, wanted)? {
                must_succeed = true;
                self.refused(&problem).replace('%', "%%")
            } else if command.trim().is_empty() {
                continue;
            } else if !has_name(command) || needs_only_the_name(command) || is_git_lfs(command) {
                let project = quoted(folders.project).replace('%', "%%");
                if is_git_lfs(command) {
                    started_in(&project, command)
                } else {
                    started_as_project(&project, command)
                }
            } else {
                must_succeed = true;
                self.in_view(command, wanted, folders)
            };
            settings.push((key(setting), started));
        }
        if !self.process.trim().is_empty() || self.set_by_task {
            let problem = self.problem(folders, Use::Compare)?;
            let started = if problem.is_some() {
                String::new()
            } else if is_git_lfs(&self.process) {
                started_in(&quoted(folders.project), &self.process)
            } else {
                must_succeed = true;
                EMPTY_FOLDER
                    .replace("@NAME@", &self.name.replace('\'', r"'\''"))
                    .replace("@PRIVATE@", &quoted(folders.private))
                    .replace(
                        "@COMMAND@",
                        &with_full_paths(&self.process, folders.project),
                    )
            };
            settings.push((key("process"), started));
        }
        if must_succeed {
            settings.push((key("required"), "true".to_owned()));
        }
        Ok(settings)
    }

    pub(crate) fn switched_off(&self) -> Settings {
        ["clean", "smudge", "process", "required"]
            .map(|setting| {
                let value = if setting == "required" { "false" } else { "" };
                (format!("filter.{}.{setting}", self.name), value.to_owned())
            })
            .into()
    }

    fn refused(&self, reason: &str) -> String {
        let text = format!(
            "crewdeck did not start the Git filter {}: {reason}",
            self.name
        );
        format!("echo '{}' >&2; exit 1", text.replace('\'', r"'\''"))
    }

    fn in_view(&self, command: &str, wanted: Use, folders: &Folders<'_>) -> String {
        let folder = |path: &Path| quoted(path).replace('%', "%%");
        let refused = self
            .refused("its command does not read the file crewdeck gives it")
            .replace('%', "%%");
        let (file, check) = match wanted {
            Use::Compare => (PLACE_FILE, CHECK.replace("@REFUSED@", &refused)),
            Use::Write => (":", String::new()),
        };
        let failed = if self.required {
            r#"exit "$crewdeck_status""#
        } else {
            r#"cat "$crewdeck_at/in"; exit 0"#
        };
        VIEW.replace("@FILE@", file)
            .replace("@FAILED@", failed)
            .replace("@CHECK@", &check)
            .replace("@PROJECT@", &folder(folders.project))
            .replace("@PRIVATE@", &folder(folders.private))
            .replace("@COMMAND@", command)
    }
}

impl Git {
    pub(crate) async fn explain_filter(&self, path: &Path, error: Error) -> Error {
        let Error::Git { stderr, .. } = &error else {
            return error;
        };
        match self.stopped_filter(path, stderr).await {
            Ok(Some(stopped)) => stopped,
            _ => error,
        }
    }

    async fn stopped_filter(&self, path: &Path, stderr: &str) -> Result<Option<Error>> {
        let problems = self.filter_problems(path, Use::Compare).await?;
        let Some((filter, reason, file)) = problems.into_iter().find_map(|(filter, reason)| {
            let (before, _) = stderr.split_once(&format!(": clean filter '{filter}' failed"))?;
            let (_, file) = before.rsplit_once("fatal: ")?;
            Some((filter, reason, file.to_owned()))
        }) else {
            return Ok(None);
        };
        let changed = self
            .status_with_filters_off(path)
            .await?
            .into_iter()
            .filter(|file| file.worktree_status == 'M')
            .map(|file| file.path)
            .collect::<Vec<_>>();
        let mut files = self.files_with_filter(path, &filter, &changed).await?;
        if !files.contains(&file) {
            files.insert(0, file);
        }
        Ok(Some(Error::FilterStopped {
            filter,
            reason,
            files,
        }))
    }

    pub(crate) async fn ensure_filters_can_write(
        &self,
        path: &Path,
        head: &str,
        commit: &str,
    ) -> Result<()> {
        let problems = self.filter_problems(path, Use::Write).await?;
        if problems.is_empty() {
            return Ok(());
        }
        let output = self
            .run(
                path,
                argv![
                    "diff",
                    "--no-ext-diff",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    head.to_owned(),
                    commit.to_owned()
                ],
            )
            .await?;
        let written = output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(|name| shown(&git_path(name)))
            .collect::<Vec<_>>();
        for (filter, reason) in problems {
            let files = self.files_with_filter(path, &filter, &written).await?;
            if !files.is_empty() {
                return Err(Error::FilterBlocksUpdate {
                    filter,
                    reason,
                    files,
                    commit: commit.to_owned(),
                });
            }
        }
        Ok(())
    }

    async fn files_with_filter(
        &self,
        path: &Path,
        filter: &str,
        files: &[String],
    ) -> Result<Vec<String>> {
        let mut matching = Vec::new();
        for some in files.chunks(FILES_AT_ONCE) {
            let mut args = argv!["check-attr", "-z", "filter", "--"];
            args.extend(some.iter().map(Into::into));
            let output = self.run(path, args).await?;
            let fields = output.stdout.split(|byte| *byte == 0).collect::<Vec<_>>();
            matching.extend(
                fields
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .filter(|entry| entry[2] == filter.as_bytes())
                    .map(|entry| String::from_utf8_lossy(entry[0]).into_owned()),
            );
        }
        Ok(matching)
    }
}

fn filter_key(key: &str) -> Option<(&str, &str)> {
    key.strip_prefix("filter.")?.rsplit_once('.')
}

fn is_git_lfs(command: &str) -> bool {
    let words = command.split_whitespace().map(plain).collect::<Vec<_>>();
    let program = words
        .first()
        .and_then(|word| word.rsplit('/').next())
        .map(|name| name.strip_suffix(".exe").unwrap_or(name));
    let one_command = !command.contains([';', '&', '|', '<', '>', '`', '$', '\n']);
    one_command
        && match program {
            Some("git-lfs") => true,
            Some("git") => words.get(1).is_some_and(|word| word == "lfs"),
            _ => false,
        }
}

fn name_positions(command: &str) -> Vec<usize> {
    let mut positions = Vec::new();
    let mut at = 0;
    while let Some(found) = command[at..].find('%') {
        let percent = at + found;
        match command.as_bytes().get(percent + 1) {
            Some(b'%') => at = percent + 2,
            Some(b'f') => {
                positions.push(percent);
                at = percent + 2;
            }
            _ => at = percent + 1,
        }
    }
    positions
}

fn has_name(command: &str) -> bool {
    !name_positions(command).is_empty()
}

fn needs_only_the_name(command: &str) -> bool {
    let words = command.split_whitespace().collect::<Vec<_>>();
    let named = words
        .iter()
        .enumerate()
        .filter(|(_, word)| word.contains("%f"))
        .collect::<Vec<_>>();
    !named.is_empty()
        && !command.contains(['`', '$', '\'', '"', '\\', '\n'])
        && named.iter().all(|(index, word)| {
            let after_option = **word == "%f"
                && index
                    .checked_sub(1)
                    .is_some_and(|before| NAME_ONLY_OPTIONS.contains(&words[before]));
            after_option
                || word
                    .strip_suffix("=%f")
                    .is_some_and(|option| NAME_ONLY_OPTIONS.contains(&option))
        })
}

fn follows_the_name(command: &str) -> bool {
    let leaves = |word: &str| {
        Path::new(word).has_root() || word.starts_with('~') || word.contains(['$', '`'])
    };
    let words = command.split_whitespace().map(plain).collect::<Vec<_>>();
    let changes_folder = words
        .windows(2)
        .any(|pair| matches!(pair[0].as_str(), "cd" | "pushd" | "-C") && leaves(&pair[1]));
    !changes_folder
        && name_positions(command).into_iter().all(|at| {
            let ends = command[at + 2..].chars().next().is_none_or(|ch| {
                ch.is_whitespace() || matches!(ch, '\'' | '"' | ')' | ';' | '|' | '&' | '<' | '>')
            });
            let before = command[..at].replace(['\'', '"'], "");
            let word = |text: &str| {
                text.rsplit(|ch: char| ch.is_whitespace() || matches!(ch, '=' | '<' | '>' | '('))
                    .next()
                    .is_some_and(leaves)
            };
            ends && (TOP_FOLDERS.iter().any(|top| before.ends_with(top))
                || !(word(&before) || leaves(&last_shell_word(&command[..at]))))
        })
}

fn last_shell_word(text: &str) -> String {
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            word.push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if quote.is_none()
            && (ch.is_whitespace() || matches!(ch, '=' | '<' | '>' | '(' | ';' | '|' | '&'))
        {
            word.clear();
        } else {
            word.push(ch);
        }
    }
    word
}

fn works_from_an_empty_folder(command: &str, project: &Path) -> bool {
    let simple = command
        .chars()
        .all(|ch| ch.is_alphanumeric() || ch.is_whitespace() || "_-./:+@,=".contains(ch));
    settings_beside(command, project).is_empty()
        && (simple || !relative_words(command).any(|word| project.join(word).exists()))
}

fn with_full_paths(command: &str, project: &Path) -> String {
    if !relative_words(command).any(|word| project.join(word).exists()) {
        return command.to_owned();
    }
    command
        .split_whitespace()
        .map(|word| {
            let (option, value) = word.split_once('=').unwrap_or(("", word));
            let relative = !value.is_empty() && !Path::new(value).has_root();
            if !relative || !project.join(value).exists() {
                return word.to_owned();
            }
            let value = quoted(&project.join(value));
            if option.is_empty() {
                value
            } else {
                format!("{option}={value}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn different_files(command: &str, folders: &Folders<'_>) -> Result<Vec<String>> {
    if folders.project == folders.task {
        return Ok(Vec::new());
    }
    let mut different = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut open = relative_words(command).filter_map(tidy).collect::<Vec<_>>();
    open.extend(settings_beside(command, folders.project));
    open.extend(settings_beside(command, folders.task));
    for name in &open {
        let (ours, theirs) = (folders.project.join(name), folders.task.join(name));
        if (ours.is_dir() || theirs.is_dir()) && !same_files(&ours, &theirs)? {
            different.insert(shown(name));
        }
    }
    while let Some(name) = open.pop() {
        if seen.len() >= FILE_LIMIT || !seen.insert(name.clone()) {
            continue;
        }
        let (ours, theirs) = (folders.project.join(&name), folders.task.join(&name));
        if !ours.is_file() && !theirs.is_file() {
            continue;
        }
        if !same_files(&ours, &theirs)? {
            different.insert(shown(&name));
        }
        let beside = name.parent().unwrap_or_else(|| Path::new(""));
        for text in [&ours, &theirs].into_iter().filter_map(|path| script(path)) {
            for word in relative_words(&text) {
                open.extend(tidy(word));
                open.extend(tidy(beside.join(word)));
            }
        }
    }
    Ok(different.into_iter().collect())
}

fn settings_beside(command: &str, folder: &Path) -> Vec<PathBuf> {
    let programs = command
        .split_whitespace()
        .map(|word| {
            let word = plain(word);
            let name = word.rsplit('/').next().unwrap_or(&word).to_lowercase();
            name.split('.').next().unwrap_or_default().to_owned()
        })
        .filter(|name| name.len() > 2 && !name.starts_with('-'))
        .collect::<Vec<_>>();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            let lower = name.to_lowercase();
            let settings = lower.starts_with('.')
                || lower.contains(".config.")
                || [".toml", ".cfg", ".ini", ".conf"]
                    .iter()
                    .any(|end| lower.ends_with(end));
            settings
                && !lower.starts_with(".git")
                && programs.iter().any(|program| {
                    lower
                        .trim_start_matches('.')
                        .strip_prefix(program.as_str())
                        .is_some_and(|rest| {
                            rest.starts_with("rc") || !rest.starts_with(char::is_alphanumeric)
                        })
                })
        })
        .map(PathBuf::from)
        .collect()
}

fn tidy(word: impl AsRef<Path>) -> Option<PathBuf> {
    let mut tidied = PathBuf::new();
    for component in word.as_ref().components() {
        match component {
            Component::Normal(part) => tidied.push(part),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir => {
                if !tidied.pop() {
                    return None;
                }
            }
            Component::Prefix(_) => return None,
        }
    }
    (!tidied.as_os_str().is_empty()).then_some(tidied)
}

fn script(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > SCRIPT_LIMIT {
        return None;
    }
    String::from_utf8(std::fs::read(path).ok()?).ok()
}

fn same_files(ours: &Path, theirs: &Path) -> Result<bool> {
    let mut open = vec![(ours.to_path_buf(), theirs.to_path_buf())];
    let mut seen = 0_usize;
    while let Some((ours, theirs)) = open.pop() {
        seen += 1;
        if seen > FILE_LIMIT {
            return Ok(false);
        }
        if ours.is_dir() && theirs.is_dir() {
            let names = |folder: &Path| -> std::io::Result<BTreeSet<_>> {
                std::fs::read_dir(folder)?
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .collect()
            };
            let entries = names(&ours)?;
            if entries != names(&theirs)? {
                return Ok(false);
            }
            open.extend(
                entries
                    .into_iter()
                    .map(|name| (ours.join(&name), theirs.join(&name))),
            );
        } else if !ours.is_file()
            || !theirs.is_file()
            || std::fs::read(&ours)? != std::fs::read(&theirs)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::ssh::computer_address;

const INCLUDE_DEPTH: usize = 8;
const CONFIG_MAX_BYTES: u64 = 1024 * 1024;
const NAMES_MAX: usize = 200;

#[must_use]
pub fn ssh_names(config: &Path) -> Vec<String> {
    let mut names = Names {
        folder: config.parent().map(Path::to_path_buf).unwrap_or_default(),
        seen: BTreeSet::new(),
        found: Vec::new(),
    };
    names.read(config, INCLUDE_DEPTH);
    names.found.truncate(NAMES_MAX);
    names.found
}

struct Names {
    folder: PathBuf,
    seen: BTreeSet<String>,
    found: Vec<String>,
}

impl Names {
    fn read(&mut self, config: &Path, depth: usize) {
        let mut text = Vec::new();
        let read =
            File::open(config).and_then(|file| file.take(CONFIG_MAX_BYTES).read_to_end(&mut text));
        if read.is_err() {
            return;
        }
        for line in String::from_utf8_lossy(&text).lines() {
            let mut words = words(line).into_iter();
            let Some(keyword) = words.next() else {
                continue;
            };
            if keyword.eq_ignore_ascii_case("host") {
                words.for_each(|name| self.add(name));
            } else if keyword.eq_ignore_ascii_case("include") && depth > 0 {
                words.for_each(|pattern| self.include(&pattern, depth - 1));
            }
        }
    }

    fn add(&mut self, name: String) {
        let is_pattern = name.contains(['*', '?', '!']);
        if !is_pattern
            && computer_address(&name).is_ok_and(|address| address == name)
            && self.seen.insert(name.clone())
        {
            self.found.push(name);
        }
    }

    fn include(&mut self, pattern: &str, depth: usize) {
        let path = match pattern.strip_prefix("~/") {
            Some(rest) => self.folder.parent().map(|home| home.join(rest)),
            None => Some(self.folder.join(pattern)),
        };
        let Some(path) = path else {
            return;
        };
        let Ok(files) = glob::glob(&path.to_string_lossy()) else {
            return;
        };
        for file in files.flatten() {
            self.read(&file, depth);
        }
    }
}

fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut first_equals = true;
    for character in line.trim().chars() {
        match character {
            '#' if !quoted && word.is_empty() => break,
            '"' => quoted = !quoted,
            '=' if !quoted && first_equals && words.len() + usize::from(!word.is_empty()) == 1 => {
                first_equals = false;
                end_word(&mut words, &mut word);
            }
            character if character.is_whitespace() && !quoted => end_word(&mut words, &mut word),
            character => word.push(character),
        }
    }
    end_word(&mut words, &mut word);
    words
}

fn end_word(words: &mut Vec<String>, word: &mut String) {
    if !word.is_empty() {
        words.push(std::mem::take(word));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::ssh_names;

    #[test]
    fn names_come_from_the_ssh_config_and_the_files_it_includes() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(".ssh");
        fs::create_dir_all(folder.join("config.d")).unwrap();
        fs::write(
            folder.join("config"),
            "Include config.d/*\nInclude ~/.ssh/more\n# Host commented\nHost mac-mini dell # note\n  HostName 192.168.1.20\nhost=build\nHost *.example.test !bad box?\nHost \"quoted\" mac-mini\nHost -oProxyCommand=x\nMatch host other\n",
        )
        .unwrap();
        fs::write(folder.join("config.d/work"), "Host work\n").unwrap();
        fs::write(folder.join("more"), "Host more\nInclude more\n").unwrap();
        assert_eq!(
            ssh_names(&folder.join("config")),
            ["work", "more", "mac-mini", "dell", "build", "quoted"]
        );
    }

    #[test]
    fn a_missing_ssh_config_has_no_names() {
        let home = tempfile::tempdir().unwrap();
        assert!(ssh_names(&home.path().join(".ssh/config")).is_empty());
    }
}

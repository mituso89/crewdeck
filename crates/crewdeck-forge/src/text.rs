use std::ops::Range;

const TITLE_LIMIT: usize = 120;
const MESSAGE_LIMIT: usize = 400;
pub(crate) const REMOVED: &str = "[removed]";
const KEY_BLOCK_START: &str = "-----BEGIN ";
const KEY_BLOCK_END: &str = "-----";
const PRIVATE_KEY_LABEL: &str = "PRIVATE KEY";
const TOKEN_FORMATS: [(&str, usize); 15] = [
    ("ghp_", 20),
    ("gho_", 20),
    ("ghu_", 20),
    ("ghs_", 20),
    ("ghr_", 20),
    ("github_pat_", 20),
    ("glpat-", 20),
    ("sk-ant-", 20),
    ("sk-proj-", 20),
    ("sk_live_", 20),
    ("xoxb-", 20),
    ("xoxp-", 20),
    ("AKIA", 16),
    ("AIza", 35),
    ("eyJ", 20),
];

pub(crate) fn pull_request_title(task_title: &str) -> String {
    title_without(task_title, &home_folders())
}

fn title_without(task_title: &str, homes: &[String]) -> String {
    let title = short_line_without(task_title, homes);
    if title.is_empty() {
        "Task from crewdeck".to_owned()
    } else {
        title
    }
}

#[must_use]
pub fn short_public_line(text: &str, private_folders: &[String]) -> String {
    let folders = private_folders
        .iter()
        .map(|folder| folder.strip_prefix(r"\\?\").unwrap_or(folder))
        .filter_map(without_last_separator)
        .chain(home_folders())
        .flat_map(|folder| [folder.replace('\\', "/"), folder.replace('/', "\\")])
        .collect::<Vec<_>>();
    short_line_without(text, &folders)
}

fn short_line_without(text: &str, homes: &[String]) -> String {
    shorten(&without_private_words(text, homes), TITLE_LIMIT)
}

pub(crate) fn pull_request_body(
    request: &str,
    task_key: &str,
    commits: usize,
    files: usize,
) -> String {
    format!(
        "Opened by crewdeck for task {}.\n\nThis {request} has {commits} {} touching {files} {}.",
        without_private_words(task_key, &home_folders()),
        plural(commits, "commit", "commits"),
        plural(files, "file", "files"),
    )
}

pub(crate) fn second_pull_request_body(
    request: &str,
    task_key: &str,
    first_url: &str,
    target: &str,
) -> String {
    format!(
        "Opened by crewdeck for task {}.\n\nThis {request} brings the same change as {first_url} into `{target}`.",
        without_private_words(task_key, &home_folders()),
    )
}

pub(crate) fn command_message(stderr: &str) -> String {
    let words = stderr
        .split_whitespace()
        .map(|word| {
            if has_url_credentials(word) {
                REMOVED
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    shorten(
        &without_private_words(&words, &home_folders()),
        MESSAGE_LIMIT,
    )
}

pub(crate) fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 { one } else { many }
}

pub(crate) fn home_folders() -> Vec<String> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .filter_map(|home| without_last_separator(&home))
        .collect()
}

fn without_last_separator(folder: &str) -> Option<String> {
    let folder = folder.trim_end_matches(['/', '\\']);
    (!folder.is_empty()).then(|| folder.to_owned())
}

fn without_private_words(text: &str, homes: &[String]) -> String {
    without_private_parts(text, homes)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn without_private_text(text: &str) -> String {
    without_private_parts(text, &home_folders())
}

fn without_private_parts(text: &str, homes: &[String]) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut at = 0;
    for part in private_parts(text, homes) {
        kept.push_str(&text[at..part.start]);
        kept.push_str(REMOVED);
        at = part.end;
    }
    kept.push_str(&text[at..]);
    kept
}

pub(crate) fn private_parts(text: &str, homes: &[String]) -> Vec<Range<usize>> {
    let mut parts = words(text)
        .filter(|word| {
            let word = &text[word.clone()];
            has_token(word) || has_url_password(word)
        })
        .collect::<Vec<_>>();
    for home in homes {
        parts.extend(home_paths(text, home));
    }
    parts.sort_by_key(|part| part.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(parts.len());
    for part in parts {
        match merged.last_mut() {
            Some(last) if part.start <= last.end => last.end = last.end.max(part.end),
            _ => merged.push(part),
        }
    }
    merged
}

fn words(text: &str) -> impl Iterator<Item = Range<usize>> {
    let mut at = 0;
    text.split(char::is_whitespace).filter_map(move |word| {
        let start = at;
        at += word.len();
        let range = start..at;
        at += text[at..].chars().next().map_or(0, char::len_utf8);
        (!word.is_empty()).then_some(range)
    })
}

fn home_paths<'a>(text: &'a str, home: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
    text.match_indices(home).filter_map(|(start, _)| {
        let after = &text[start + home.len()..];
        let longer_name = after
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'));
        (!longer_name).then(|| {
            let rest = after.find(char::is_whitespace).unwrap_or(after.len());
            start..start + home.len() + rest
        })
    })
}

fn has_url_credentials(word: &str) -> bool {
    url_users(word).next().is_some()
}

fn has_url_password(word: &str) -> bool {
    url_users(word).any(|user| user.contains(':'))
}

fn url_users(word: &str) -> impl Iterator<Item = &str> {
    word.match_indices("://").filter_map(|(at, mark)| {
        let authority = word[at + mark.len()..].split(['/', '?', '#']).next()?;
        authority.rsplit_once('@').map(|(user, _)| user)
    })
}

pub(crate) fn has_token(word: &str) -> bool {
    word.split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')))
        .any(|part| {
            TOKEN_FORMATS.iter().any(|(prefix, length)| {
                part.strip_prefix(prefix)
                    .is_some_and(|secret| secret.len() >= *length)
            })
        })
}

pub(crate) fn has_private_key(text: &str) -> bool {
    text.split(KEY_BLOCK_START).skip(1).any(|block| {
        block
            .split_once(KEY_BLOCK_END)
            .is_some_and(|(label, _)| label.contains(PRIVATE_KEY_LABEL))
    })
}

pub(crate) fn same_name(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

pub(crate) fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut short = text.chars().take(limit - 3).collect::<String>();
    short.push_str("...");
    short
}

#[cfg(test)]
mod tests {
    use super::{
        command_message, pull_request_body, pull_request_title, short_public_line, title_without,
        without_private_parts, without_private_text,
    };

    #[test]
    fn titles_drop_the_real_home_folder_and_known_tokens() {
        let homes = ["/home/someone".to_owned(), "C:\\Users\\Some One".to_owned()];
        for private in [
            "/home/someone",
            "/home/someone/work/app",
            "C:\\Users\\Some One\\app",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "token=github_pat_11AAAAAAA0abcdefghijkl_mnop",
            &format!("sk-ant-api03-{}", "a1B2".repeat(10)),
            "AKIAIOSFODNN7EXAMPLE",
            "postgres://app:hunter2@db.example.test/main",
            r#"{"api":"http://x","db":"postgres://app:hunter2@db/main"}"#,
            "http://a/,postgres://app:hunter2@db",
            "https://host/?next=postgres://app:hunter2@db",
        ] {
            assert_eq!(
                title_without(&format!("Fix the bug in {private} today"), &homes),
                "Fix the bug in [removed] today",
                "{private}"
            );
        }
    }

    #[test]
    fn private_parts_go_without_changing_the_space_around_them() {
        let homes = ["/home/someone".to_owned()];
        assert_eq!(
            without_private_parts(
                "  cd /home/someone/app\n\texport T=ghp_abcdefghijklmnopqrstuvwxyz0123456789\n",
                &homes
            ),
            "  cd [removed]\n\texport [removed]\n"
        );
        assert_eq!(
            without_private_parts("a\u{a0}/home/someone/\u{e9}t\u{e9}\u{2003}b", &homes),
            "a\u{a0}[removed]\u{2003}b"
        );
    }

    #[test]
    fn titles_that_only_resemble_something_private_are_unchanged() {
        let homes = ["/home/someone".to_owned()];
        for title in [
            "Add the /home/settings route",
            "Fix /home/someone-else and /users/list",
            "Move ~/app docs to sk-learn-pipelines",
            "Clone ssh://git@github.com/acme/demo",
            "Compare https://example.test/a,ssh://git@github.com/acme/demo",
            "Handle a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6",
            "Visit Eyjafjallajokull with ghp_ prefixes",
        ] {
            assert_eq!(title_without(title, &homes), title);
        }
    }

    #[test]
    fn titles_keep_ordinary_text_on_one_line_and_short() {
        assert_eq!(
            pull_request_title("Fix login\n  for https://example.test/users/list"),
            "Fix login for https://example.test/users/list"
        );
        assert_eq!(pull_request_title(" \n "), "Task from crewdeck");
        assert_eq!(pull_request_title(&"a ".repeat(200)).chars().count(), 120);
    }

    #[test]
    fn a_public_line_is_short_and_has_no_private_words() {
        assert_eq!(
            short_public_line("Use\n ghp_abcdefghijklmnopqrstuvwxyz0123456789  now", &[]),
            "Use [removed] now"
        );
        assert_eq!(
            short_public_line(&"a ".repeat(200), &[]).chars().count(),
            120
        );
        assert_eq!(short_public_line(" \n ", &[]), "");
    }

    #[test]
    fn a_public_line_drops_the_given_folders_with_either_separator() {
        let folders = [
            "/srv/work/app/".to_owned(),
            "C:/work/app".to_owned(),
            r"\\?\D:\data\task-12".to_owned(),
        ];
        for (text, expected) in [
            ("Fix /srv/work/app/src now", "Fix [removed] now"),
            ("Fix /srv/work/app", "Fix [removed]"),
            ("Fix C:/work/app/src now", "Fix [removed] now"),
            (r"Fix C:\work\app\src now", "Fix [removed] now"),
            (r"Fix D:\data\task-12\src now", "Fix [removed] now"),
            ("Fix D:/data/task-12/src now", "Fix [removed] now"),
            ("Fix /srv/work/apples now", "Fix /srv/work/apples now"),
        ] {
            assert_eq!(short_public_line(text, &folders), expected);
        }
        assert_eq!(
            short_public_line("Fix the /login route", &["/".to_owned()]),
            "Fix the /login route"
        );
    }

    #[test]
    fn pull_request_titles_keep_folders_outside_the_home_folder() {
        assert_eq!(
            pull_request_title("Fix the build in /srv/work/app/src"),
            "Fix the build in /srv/work/app/src"
        );
    }

    #[test]
    fn the_body_counts_the_change() {
        assert_eq!(
            pull_request_body("pull request", "DE-1", 1, 2),
            "Opened by crewdeck for task DE-1.\n\nThis pull request has 1 commit touching 2 files."
        );
    }

    #[test]
    fn command_messages_drop_credentials() {
        let message = command_message(
            "fatal: unable to access 'https://someone:hunter2@github.com/acme/demo/' with gho_abcdefghijklmnopqrstuvwxyz0123456789",
        );
        assert_eq!(message, "fatal: unable to access [removed] with [removed]");
        assert_eq!(
            command_message("proxy=http://a/,https://someone@github.com/acme/demo failed"),
            "[removed] failed"
        );
    }
    #[test]
    fn longer_texts_keep_their_lines_without_the_private_words() {
        assert_eq!(
            without_private_text(
                "Use  it:\n\n- key ghp_abcdefghijklmnopqrstuvwxyz0123456789\n- https://me:pw@example.test/x\tand https://example.test/y\n"
            ),
            "Use  it:\n\n- key [removed]\n- [removed]\tand https://example.test/y\n"
        );
    }
}

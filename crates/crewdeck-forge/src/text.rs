const TITLE_LIMIT: usize = 120;
const MESSAGE_LIMIT: usize = 400;
const REMOVED: &str = "[removed]";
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
    let title = shorten(&without_private_words(task_title, homes), TITLE_LIMIT);
    if title.is_empty() {
        "Task from crewdeck".to_owned()
    } else {
        title
    }
}

pub(crate) fn pull_request_body(task_key: &str, commits: usize, files: usize) -> String {
    format!(
        "Opened by crewdeck for task {}.\n\nThis pull request has {commits} {} touching {files} {}.",
        without_private_words(task_key, &home_folders()),
        plural(commits, "commit", "commits"),
        plural(files, "file", "files"),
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

fn home_folders() -> Vec<String> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|home| home.trim_end_matches(['/', '\\']).to_owned())
        .filter(|home| !home.is_empty())
        .collect()
}

fn without_private_words(text: &str, homes: &[String]) -> String {
    let mut text = text.to_owned();
    for home in homes {
        text = without_home_folder(&text, home);
    }
    text.split_whitespace()
        .map(|word| if has_token(word) { REMOVED } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn without_private_text(text: &str) -> String {
    let mut text = text.to_owned();
    for home in home_folders() {
        text = without_home_folder(&text, &home);
    }
    text.split_inclusive(char::is_whitespace)
        .map(|part| {
            let word = part.trim_end_matches(char::is_whitespace);
            if has_token(word) || has_url_credentials(word) {
                format!("{REMOVED}{}", &part[word.len()..])
            } else {
                part.to_owned()
            }
        })
        .collect()
}

fn without_home_folder(text: &str, home: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(home) {
        let after = &rest[at + home.len()..];
        kept.push_str(&rest[..at]);
        if after
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
        {
            kept.push_str(home);
            rest = after;
        } else {
            kept.push_str(REMOVED);
            rest = after
                .find(char::is_whitespace)
                .map_or("", |end| &after[end..]);
        }
    }
    kept.push_str(rest);
    kept
}

fn has_url_credentials(word: &str) -> bool {
    word.split_once("://").is_some_and(|(_, rest)| {
        rest.split(['/', '?', '#'])
            .next()
            .is_some_and(|authority| authority.contains('@'))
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
        command_message, pull_request_body, pull_request_title, title_without, without_private_text,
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
        ] {
            assert_eq!(
                title_without(&format!("Fix the bug in {private} today"), &homes),
                "Fix the bug in [removed] today",
                "{private}"
            );
        }
    }

    #[test]
    fn titles_that_only_resemble_something_private_are_unchanged() {
        let homes = ["/home/someone".to_owned()];
        for title in [
            "Add the /home/settings route",
            "Fix /home/someone-else and /users/list",
            "Move ~/app docs to sk-learn-pipelines",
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
    fn the_body_counts_the_change() {
        assert_eq!(
            pull_request_body("DE-1", 1, 2),
            "Opened by crewdeck for task DE-1.\n\nThis pull request has 1 commit touching 2 files."
        );
    }

    #[test]
    fn command_messages_drop_credentials() {
        let message = command_message(
            "fatal: unable to access 'https://someone:hunter2@github.com/acme/demo/' with gho_abcdefghijklmnopqrstuvwxyz0123456789",
        );
        assert_eq!(message, "fatal: unable to access [removed] with [removed]");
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

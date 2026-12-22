const TITLE_LIMIT: usize = 120;
const MESSAGE_LIMIT: usize = 400;
const REMOVED: &str = "[removed]";
const LONG_TOKEN: usize = 32;
const SECRET_PREFIXES: [&str; 14] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "sk-",
    "sk_live_",
    "xoxb-",
    "xoxp-",
    "akia",
    "aiza",
    "eyj",
];

pub(crate) fn pull_request_title(task_title: &str) -> String {
    let words = without_private_words(task_title);
    let title = shorten(&words, TITLE_LIMIT);
    if title.is_empty() {
        "Task from crewdeck".to_owned()
    } else {
        title
    }
}

pub(crate) fn pull_request_body(task_key: &str, commits: usize, files: usize) -> String {
    format!(
        "Opened by crewdeck for task {}.\n\nThis pull request has {commits} {} touching {files} {}.",
        without_private_words(task_key),
        plural(commits, "commit", "commits"),
        plural(files, "file", "files"),
    )
}

pub(crate) fn command_message(stderr: &str) -> String {
    shorten(&without_private_words(stderr), MESSAGE_LIMIT)
}

pub(crate) fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 { one } else { many }
}

fn without_private_words(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            if is_private(word) {
                REMOVED.to_owned()
            } else {
                word.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_private(word: &str) -> bool {
    has_home_path(word) || has_url_credentials(word) || has_secret(word)
}

fn has_home_path(word: &str) -> bool {
    let lower = word.to_ascii_lowercase().replace('\\', "/");
    if ["/home/", "/users/", "/root/", "~/", "file://"]
        .iter()
        .any(|mark| lower.contains(mark))
    {
        return !lower.contains("://") || lower.contains("file://");
    }
    ["HOME", "USERPROFILE"].iter().any(|name| {
        std::env::var(name).is_ok_and(|home| home.len() > 1 && word.contains(home.as_str()))
    })
}

fn has_url_credentials(word: &str) -> bool {
    word.split_once("://").is_some_and(|(_, rest)| {
        rest.split(['/', '?', '#'])
            .next()
            .is_some_and(|authority| authority.contains('@'))
    })
}

fn has_secret(word: &str) -> bool {
    if word.contains("-----BEGIN") {
        return true;
    }
    word.split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')))
        .any(|part| {
            let lower = part.to_ascii_lowercase();
            let known = SECRET_PREFIXES
                .iter()
                .any(|prefix| lower.starts_with(prefix) && part.len() >= prefix.len() + 8);
            known || looks_random(part)
        })
}

fn looks_random(part: &str) -> bool {
    part.len() >= LONG_TOKEN
        && !part.contains(['-', '_'])
        && !part.chars().all(|ch| ch.is_ascii_hexdigit())
        && part.chars().any(|ch| ch.is_ascii_digit())
        && part.chars().any(|ch| ch.is_ascii_alphabetic())
}

fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut short = text.chars().take(limit - 3).collect::<String>();
    short.push_str("...");
    short
}

#[cfg(test)]
mod tests {
    use super::{command_message, pull_request_body, pull_request_title};

    #[test]
    fn titles_drop_home_paths_and_secrets() {
        for private in [
            "/home/someone/work/app",
            "/Users/someone/app",
            "C:\\Users\\someone\\app",
            "~/app",
            "file:///srv/app",
            "ghp_abcdefghijklmnop1234",
            "token=github_pat_11AAAAAAA0abcdefgh",
            "sk-ant-REDACTED",
            "https://someone:pass@github.com/acme/demo",
            "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6",
        ] {
            assert_eq!(
                pull_request_title(&format!("Fix the bug in {private} today")),
                "Fix the bug in [removed] today",
                "{private}"
            );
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
            "fatal: unable to access 'https://x:gho_abcdefghijklmnop@github.com/acme/demo/'",
        );
        assert!(!message.contains("gho_"), "{message}");
    }
}

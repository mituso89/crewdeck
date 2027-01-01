use crewdeck_types::TicketWriteId;

use super::refused;
use crate::Result;
use crate::card::escape_html;
use crate::markdown::html_to_markdown;
use crate::text::{shorten, without_private_text};

const COMMENT_MAX_CHARS: usize = 8_000;
const DESCRIPTION_MAX_CHARS: usize = 16_000;
const TITLE_MAX_CHARS: usize = 255;
const READ_TEXT_MAX_CHARS: usize = 20_000;
const READ_COMMENT_MAX_CHARS: usize = 4_000;
const REFERENCE_CHARS: usize = 12;

fn clean(what: &str, text: &str, most: usize) -> Result<String> {
    let text = without_private_text(text.trim()).replace("\r\n", "\n");
    let chars = text.chars().count();
    if text.is_empty() {
        return Err(refused(format!("{what} must not be empty")));
    }
    if chars > most {
        return Err(refused(format!(
            "{what} can have at most {most} characters; this one has {chars}"
        )));
    }
    Ok(text)
}

pub(super) fn clean_comment(text: &str) -> Result<String> {
    clean("the comment", text, COMMENT_MAX_CHARS)
}

pub(super) fn clean_description(text: &str) -> Result<String> {
    clean("the description", text, DESCRIPTION_MAX_CHARS)
}

pub(super) fn clean_title(text: &str) -> Result<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clean("the title", &line, TITLE_MAX_CHARS)
}

pub(super) fn mark(id: TicketWriteId) -> String {
    let id = id.0.simple().to_string();
    let reference = &id[id.len() - REFERENCE_CHARS..];
    format!("Sent by crewdeck, ref {reference}")
}

pub(super) fn signed(text: &str, id: TicketWriteId) -> String {
    format!("{text}\n\n{}", mark(id))
}

pub(super) fn signed_html(text: &str, id: TicketWriteId) -> String {
    let lines = signed(text, id)
        .lines()
        .map(html_line)
        .collect::<Vec<_>>()
        .join("<br>");
    format!("<div>{lines}</div>")
}

fn html_line(line: &str) -> String {
    line.split_inclusive(char::is_whitespace)
        .map(|part| {
            let word = part.trim_end();
            let space = &part[word.len()..];
            let address = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')']);
            if !address.starts_with("https://") {
                return escape_html(part);
            }
            let shown = escape_html(address);
            let rest = escape_html(&word[address.len()..]);
            format!("<a href=\"{shown}\">{shown}</a>{rest}{space}")
        })
        .collect()
}

pub(super) fn long_text(html: &str) -> String {
    shorten(html_to_markdown(html, &[]).trim(), READ_TEXT_MAX_CHARS)
}

pub(super) fn comment_text(html: &str) -> String {
    shorten(html_to_markdown(html, &[]).trim(), READ_COMMENT_MAX_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> TicketWriteId {
        "018f3f3c-7f42-7000-8000-0000000abcde".parse().unwrap()
    }

    #[test]
    fn a_sent_text_is_plain_and_only_its_addresses_become_links() {
        let html = signed_html(
            "Fixed in https://dev.azure.com/example/Shop/_git/web/pullrequest/7.\n\n<img src=x> & ![a](https://example.test/a.png) <script>",
            id(),
        );
        let address = "https://dev.azure.com/example/Shop/_git/web/pullrequest/7";
        assert_eq!(
            html,
            format!(
                "<div>Fixed in <a href=\"{address}\">{address}</a>.<br><br>&lt;img src=x&gt; &amp; ![a](https://example.test/a.png) &lt;script&gt;<br><br>Sent by crewdeck, ref 0000000abcde</div>"
            )
        );
    }

    #[test]
    fn an_address_cannot_break_out_of_its_link() {
        let html = signed_html("https://example.test/\"onclick=\"x", id());
        assert!(!html.contains("\"onclick"), "{html}");
    }

    #[test]
    fn texts_that_are_empty_or_too_long_are_refused() {
        for (error, reason) in [
            (clean_comment(" \n ").unwrap_err(), "must not be empty"),
            (
                clean_comment(&"a".repeat(COMMENT_MAX_CHARS + 1)).unwrap_err(),
                "at most 8000 characters",
            ),
            (
                clean_title(&"a".repeat(TITLE_MAX_CHARS + 1)).unwrap_err(),
                "at most 255 characters",
            ),
        ] {
            assert!(error.to_string().contains(reason), "{error}");
        }
    }

    #[test]
    fn known_keys_are_removed_and_a_title_stays_on_one_line() {
        assert_eq!(
            clean_title("Totals\n ghp_abcdefghijklmnopqrstuvwxyz0123456789 wrong").unwrap(),
            "Totals [removed] wrong"
        );
    }

    #[test]
    fn the_text_of_a_ticket_is_read_without_its_pictures_and_code() {
        let text = long_text(
            "<div>Totals are <b>wrong</b><script>run()</script></div><img src=\"https://example.test/a.png\"><ul><li>one</li></ul>",
        );
        assert!(text.contains("Totals are <b>wrong</b>"), "{text}");
        assert!(text.contains("one"), "{text}");
        assert!(!text.contains("run()") && !text.contains("a.png"), "{text}");
    }
}

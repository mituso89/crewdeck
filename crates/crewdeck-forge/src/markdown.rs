use crewdeck_types::{Card, CardShape};
use dom_query::{Document, NodeRef};
use url::Url;

use crate::text::{REMOVED, private_parts, without_private_parts};

const FOOTER: &str = "This is a read-only copy of a card from crewdeck. Answers and comments on this page do not reach crewdeck.";
const NO_PICTURE: &str = "[picture not included]";
const DEEPEST_INDENT: usize = 6;

pub(crate) fn card_markdown(card: &Card, homes: &[String]) -> String {
    let mut blocks = vec![
        format!("# {}", one_line(&card.title, homes)),
        html_to_markdown(&card.body_html, homes),
    ];
    if let CardShape::Decision { options, .. } = &card.shape {
        blocks.push("## Options".to_owned());
        blocks.push(
            options
                .iter()
                .map(|option| {
                    let advice = if option.recommended {
                        " (recommended)"
                    } else {
                        ""
                    };
                    format!("- {}{advice}", one_line(&option.label, homes))
                })
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    blocks.push("---".to_owned());
    blocks.push(FOOTER.to_owned());
    blocks.retain(|block| !block.is_empty());
    let mut text = blocks.join("\n\n");
    text.push('\n');
    text
}

fn one_line(text: &str, homes: &[String]) -> String {
    let runs = vec![Run {
        style: Style::Plain,
        text: text.to_owned(),
    }];
    without_empty(lines(runs, homes, Place::Block)).join(" ")
}

fn html_to_markdown(html: &str, homes: &[String]) -> String {
    let document = Document::fragment(html);
    let root = document.root();
    let mut writer = Writer::new(homes);
    let mut next = root.first_child();
    while let Some(node) = next {
        writer.open(&node);
        next = node.first_child();
        let mut finished = node;
        while next.is_none() {
            writer.close(&finished);
            next = finished.next_sibling();
            match finished.parent() {
                Some(parent) if next.is_none() && parent.id != root.id => finished = parent,
                _ => break,
            }
        }
    }
    writer.end_block();
    writer.out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Plain,
    Bold,
    Code,
    Address,
    Fixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Block,
    Cell,
}

struct Run {
    style: Style,
    text: String,
}

struct Indent {
    marker: Option<String>,
    rest: String,
}

struct Table {
    depth: usize,
    rows: Vec<Vec<String>>,
}

struct Writer<'a> {
    homes: &'a [String],
    out: String,
    runs: Vec<Run>,
    code_block: String,
    lists: Vec<Option<usize>>,
    indents: Vec<Indent>,
    after_item: bool,
    table: Option<Table>,
    skipped: usize,
    pre: usize,
    code: usize,
    bold: usize,
    heading: usize,
}

impl<'a> Writer<'a> {
    fn new(homes: &'a [String]) -> Self {
        Self {
            homes,
            out: String::new(),
            runs: Vec::new(),
            code_block: String::new(),
            lists: Vec::new(),
            indents: Vec::new(),
            after_item: false,
            table: None,
            skipped: 0,
            pre: 0,
            code: 0,
            bold: 0,
            heading: 0,
        }
    }

    fn open(&mut self, node: &NodeRef<'_>) {
        if node.is_text() {
            if self.skipped == 0 {
                self.text(&node.text());
            }
            return;
        }
        let Some(name) = node.node_name() else {
            return;
        };
        let name = name.as_ref();
        if self.skipped == 0 && matches!(name, "img" | "svg") {
            self.push(Style::Fixed, NO_PICTURE);
        }
        if is_dropped(name) {
            self.skipped += 1;
        }
        if self.skipped > 0 {
            return;
        }
        if is_block(name) {
            self.end_block();
        }
        match name {
            "br" => self.text("\n"),
            "b" | "strong" | "dt" => self.bold += 1,
            "code" | "kbd" | "samp" => self.code += 1,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.heading += 1,
            "pre" => self.pre += 1,
            "ul" => self.lists.push(None),
            "ol" => self.lists.push(Some(0)),
            "li" => self.open_item(),
            "blockquote" => self.indent("> ".to_owned(), "> ".to_owned()),
            "hr" if self.table.is_none() => self.block("---"),
            "table" => match &mut self.table {
                Some(table) => table.depth += 1,
                None => {
                    self.table = Some(Table {
                        depth: 1,
                        rows: Vec::new(),
                    });
                }
            },
            "tr" => {
                if let Some(table) = self.outer_table() {
                    table.rows.push(Vec::new());
                }
            }
            "td" | "th" | "caption" if self.outer_table().is_some() => self.runs.clear(),
            _ => {}
        }
    }

    fn close(&mut self, node: &NodeRef<'_>) {
        let Some(name) = node.node_name() else {
            return;
        };
        let name = name.as_ref();
        if self.skipped > 0 {
            if is_dropped(name) {
                self.skipped -= 1;
            }
            return;
        }
        if name == "a" {
            self.address(node.attr("href").as_deref());
        }
        match name {
            "td" | "th" => self.close_cell(),
            "caption" if self.outer_table().is_some() => {
                let lines = self.take_lines(Place::Block);
                self.paragraphs(lines);
            }
            _ if is_block(name) => self.end_block(),
            _ => {}
        }
        match name {
            "b" | "strong" | "dt" => self.bold -= 1,
            "code" | "kbd" | "samp" => self.code -= 1,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.heading -= 1,
            "pre" => self.pre -= 1,
            "ul" | "ol" => {
                self.lists.pop();
            }
            "li" | "blockquote" if self.table.is_none() => {
                self.indents.pop();
            }
            "table" => self.close_table(),
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.pre > 0 && self.table.is_none() {
            self.code_block.push_str(text);
            return;
        }
        let style = if self.code > 0 || self.pre > 0 {
            Style::Code
        } else if self.bold > 0 {
            Style::Bold
        } else {
            Style::Plain
        };
        self.push(style, text);
    }

    fn push(&mut self, style: Style, text: &str) {
        if self.pre > 0 && self.table.is_none() {
            self.code_block.push_str(text);
            return;
        }
        match self.runs.last_mut() {
            Some(last) if last.style == style => last.text.push_str(text),
            _ => self.runs.push(Run {
                style,
                text: text.to_owned(),
            }),
        }
    }

    fn address(&mut self, href: Option<&str>) {
        let Some(url) = href.and_then(web_address) else {
            return;
        };
        let shown = self.runs.iter().map(|run| run.text.as_str());
        let shown = shown.collect::<String>();
        let shown = shown.trim_end();
        if shown.ends_with(url.trim_end_matches('/')) || shown.ends_with(&url) {
            return;
        }
        self.push(Style::Plain, " (");
        if private_parts(&url, self.homes).is_empty() {
            self.push(Style::Address, &url);
        } else {
            self.push(Style::Fixed, REMOVED);
        }
        self.push(Style::Plain, ")");
    }

    fn open_item(&mut self) {
        if self.table.is_some() {
            self.push(Style::Plain, "- ");
            return;
        }
        let marker = match self.lists.last_mut() {
            Some(Some(number)) => {
                *number += 1;
                format!("{number}. ")
            }
            _ => "- ".to_owned(),
        };
        let rest = " ".repeat(marker.len());
        self.indent(marker, rest);
    }

    fn indent(&mut self, marker: String, rest: String) {
        if self.table.is_some() {
            return;
        }
        let deep = self.indents.len() >= DEEPEST_INDENT;
        self.indents.push(Indent {
            marker: (!deep).then_some(marker),
            rest: if deep { String::new() } else { rest },
        });
    }

    fn outer_table(&mut self) -> Option<&mut Table> {
        self.table.as_mut().filter(|table| table.depth == 1)
    }

    fn close_cell(&mut self) {
        if self.outer_table().is_none() {
            self.push(Style::Plain, "\n");
            return;
        }
        let cell = without_empty(self.take_lines(Place::Cell)).join("<br>");
        if let Some(row) = self.outer_table().and_then(|table| table.rows.last_mut()) {
            row.push(cell);
        }
    }

    fn close_table(&mut self) {
        let Some(table) = &mut self.table else {
            return;
        };
        table.depth -= 1;
        if table.depth > 0 {
            return;
        }
        self.runs.clear();
        let mut rows = self
            .table
            .take()
            .map(|table| table.rows)
            .unwrap_or_default();
        rows.retain(|row| !row.is_empty());
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        let Some(header) = rows.first_mut() else {
            return;
        };
        header.resize(columns, String::new());
        rows.insert(1, vec!["---".to_owned(); columns]);
        let rows = rows
            .iter()
            .map(|row| format!("| {} |", row.join(" | ")))
            .collect::<Vec<_>>();
        self.block(&rows.join("\n"));
    }

    fn take_lines(&mut self, place: Place) -> Vec<String> {
        lines(std::mem::take(&mut self.runs), self.homes, place)
    }

    fn end_block(&mut self) {
        if self.table.is_some() {
            self.push(Style::Plain, "\n");
            return;
        }
        if !self.code_block.is_empty() {
            let code = std::mem::take(&mut self.code_block).replace('\r', "\n");
            let code = without_private_parts(&code, self.homes);
            let code = code.trim_end().trim_start_matches('\n');
            if !code.is_empty() {
                let fence = "`".repeat(longest_backticks(code).max(2) + 1);
                self.block(&format!("{fence}\n{code}\n{fence}"));
            }
        }
        let lines = self.take_lines(Place::Block);
        self.paragraphs(lines);
    }

    fn paragraphs(&mut self, lines: Vec<String>) {
        if self.heading > 0 {
            let title = without_empty(lines).join(" ");
            if !title.is_empty() {
                self.block(&format!("### {title}"));
            }
            return;
        }
        for paragraph in lines.split(String::is_empty) {
            if !paragraph.is_empty() {
                self.block(&paragraph.join("\\\n"));
            }
        }
    }

    fn block(&mut self, text: &str) {
        let starts_item = self.indents.iter().any(|indent| indent.marker.is_some());
        if !self.out.is_empty() {
            self.out.push_str(if starts_item && self.after_item {
                "\n"
            } else {
                "\n\n"
            });
        }
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                self.out.push('\n');
            }
            for indent in &mut self.indents {
                let marker = indent.marker.take();
                self.out.push_str(marker.as_deref().unwrap_or(&indent.rest));
            }
            self.out.push_str(line);
        }
        self.after_item = !self.indents.is_empty();
    }
}

fn is_dropped(name: &str) -> bool {
    matches!(
        name,
        "script"
            | "style"
            | "template"
            | "noscript"
            | "title"
            | "svg"
            | "math"
            | "iframe"
            | "object"
            | "embed"
            | "video"
            | "audio"
            | "canvas"
    )
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "center"
            | "dd"
            | "details"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "ul"
    )
}

fn web_address(href: &str) -> Option<String> {
    let url = Url::parse(href.trim()).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.as_str().replace('|', "%7C"))
}

fn without_empty(mut lines: Vec<String>) -> Vec<String> {
    lines.retain(|line| !line.is_empty());
    lines
}

fn lines(runs: Vec<Run>, homes: &[String], place: Place) -> Vec<String> {
    let mut lines = vec![Line::new(place)];
    for run in without_private_runs(runs, homes) {
        for (index, part) in run.text.split('\n').enumerate() {
            if index > 0 {
                lines.push(Line::new(place));
            }
            if let Some(line) = lines.last_mut() {
                line.push(run.style, part);
            }
        }
    }
    lines.into_iter().map(|line| line.text).collect()
}

fn without_private_runs(runs: Vec<Run>, homes: &[String]) -> Vec<Run> {
    let text = runs.iter().map(|run| run.text.as_str()).collect::<String>();
    let private = private_parts(&text, homes);
    if private.is_empty() {
        return runs;
    }
    let mut kept = Vec::with_capacity(runs.len());
    let mut private = private.into_iter().peekable();
    let mut start = 0;
    for run in runs {
        let end = start + run.text.len();
        let mut at = start;
        while let Some(part) = private.peek().filter(|part| part.start < end) {
            if part.start >= at {
                kept.push(Run {
                    style: run.style,
                    text: text[at..part.start].to_owned(),
                });
                kept.push(Run {
                    style: Style::Fixed,
                    text: REMOVED.to_owned(),
                });
            }
            at = part.end.min(end);
            if part.end > end {
                break;
            }
            private.next();
        }
        kept.push(Run {
            style: run.style,
            text: text[at..end].to_owned(),
        });
        start = end;
    }
    kept
}

struct Line {
    text: String,
    place: Place,
    space: bool,
}

impl Line {
    fn new(place: Place) -> Self {
        Self {
            text: String::new(),
            place,
            space: false,
        }
    }

    fn push(&mut self, style: Style, part: &str) {
        let words = part.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        if words.is_empty() {
            self.space |= !part.is_empty();
            return;
        }
        if (self.space || part.starts_with(is_space)) && !self.text.is_empty() {
            self.text.push(' ');
        }
        self.space = part.ends_with(is_space);
        match style {
            Style::Plain => {
                let starts_line = self.text.is_empty() && self.place == Place::Block;
                self.text.push_str(&escape(&words, starts_line));
            }
            Style::Bold => {
                self.text.push_str("<b>");
                self.text.push_str(&escape(&words, false));
                self.text.push_str("</b>");
            }
            Style::Code => self.push_code(&words),
            Style::Address => {
                self.text.push('<');
                self.text.push_str(&words);
                self.text.push('>');
            }
            Style::Fixed => self.text.push_str(&words),
        }
    }

    fn push_code(&mut self, code: &str) {
        let fence = "`".repeat(longest_backticks(code) + 1);
        let pad = if code.starts_with('`') || code.ends_with('`') {
            " "
        } else {
            ""
        };
        let code = match self.place {
            Place::Block => code.to_owned(),
            Place::Cell => code.replace('|', "\\|"),
        };
        self.text
            .push_str(&format!("{fence}{pad}{code}{pad}{fence}"));
    }
}

fn is_space(ch: char) -> bool {
    ch.is_ascii_whitespace()
}

fn longest_backticks(text: &str) -> usize {
    text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0)
}

fn escape(text: &str, starts_line: bool) -> String {
    let mut escaped = String::with_capacity(text.len());
    let number = text.len()
        - text
            .trim_start_matches(|ch: char| ch.is_ascii_digit())
            .len();
    let mut before: Option<char> = None;
    for (at, ch) in text.char_indices() {
        let after = &text[at + ch.len_utf8()..];
        let special = match ch {
            '\\' | '`' | '*' | '[' | ']' | '<' | '~' | '|' | '$' => true,
            '_' => {
                !(before.is_some_and(char::is_alphanumeric)
                    && after.starts_with(char::is_alphanumeric))
            }
            '#' => before.is_none_or(char::is_whitespace),
            '&' => starts_entity(after),
            '-' | '+' | '=' | '>' => starts_line && at == 0,
            '.' | ')' => starts_line && number > 0 && at == number,
            _ => false,
        };
        if special {
            escaped.push('\\');
        }
        escaped.push(ch);
        before = Some(ch);
    }
    escaped
}

fn starts_entity(after: &str) -> bool {
    let name = after.trim_start_matches(|ch: char| ch.is_ascii_alphanumeric() || ch == '#');
    name.len() < after.len() && name.starts_with(';')
}

#[cfg(test)]
mod tests {
    use crewdeck_types::{Card, CardId, CardPurpose, CardShape, DecisionOption, TaskId};

    use super::{card_markdown, html_to_markdown};

    fn markdown(html: &str) -> String {
        html_to_markdown(html, &["/home/someone".to_owned()])
    }

    fn card(title: &str, body: &str, shape: CardShape) -> Card {
        Card {
            id: CardId::new(),
            task_id: TaskId::new(),
            title: title.to_owned(),
            body_html: body.to_owned(),
            shape,
            purpose: CardPurpose::Decision,
            remember_command: None,
            created_at_ms: 0,
            resolved_at_ms: None,
        }
    }

    #[test]
    fn a_decision_has_its_question_and_options_but_not_the_answer() {
        let option = |id: &str, label: &str, recommended| DecisionOption {
            id: id.to_owned(),
            label: label.to_owned(),
            recommended,
        };
        let shape = CardShape::Decision {
            options: vec![
                option("redis", "Redis", true),
                option("memory", "In *memory*", false),
            ],
            answer: Some("memory".to_owned()),
            expired_at_ms: None,
        };
        assert_eq!(
            card_markdown(&card("Which cache?", "<p>Pick one.</p>", shape), &[]),
            "# Which cache?\n\nPick one.\n\n## Options\n\n- Redis (recommended)\n- In \\*memory\\*\n\n---\n\nThis is a read-only copy of a card from crewdeck. Answers and comments on this page do not reach crewdeck.\n"
        );
    }

    #[test]
    fn titles_and_options_lose_private_text_too() {
        let shape = CardShape::Decision {
            options: vec![DecisionOption {
                id: "a".to_owned(),
                label: "Use /home/someone/a".to_owned(),
                recommended: false,
            }],
            answer: None,
            expired_at_ms: None,
        };
        let text = card_markdown(
            &card("Clean /home/someone/b now?", "<p>x</p>", shape),
            &["/home/someone".to_owned()],
        );
        assert!(text.starts_with("# Clean [removed] now?\n"), "{text}");
        assert!(text.contains("\n- Use [removed]\n"), "{text}");
    }

    #[test]
    fn scripts_styles_comments_and_pictures_are_not_sent() {
        let text = markdown(
            "<style>p { color: red }</style><script>steal()</script><!-- hidden --><p onclick=\"x()\">Before <img src=\"https://tracker.example/x.png\" alt=\"chart\"> after</p><svg><text>drawn</text></svg><iframe src=\"https://example.com\">frame</iframe><template><p>later</p></template>",
        );
        assert_eq!(
            text,
            "Before [picture not included] after\n\n[picture not included]"
        );
    }

    #[test]
    fn lists_tables_and_code_keep_their_shape() {
        assert_eq!(
            markdown(
                "<h2>Plan</h2><ul><li>one<ul><li>deep</li></ul></li><li><p>two</p><p>more</p></li></ul><ol><li>first</li><li>second</li></ol>"
            ),
            "### Plan\n\n- one\n  - deep\n- two\n\n  more\n1. first\n2. second"
        );
        assert_eq!(
            markdown(
                "<table><thead><tr><th>Name</th><th>Cost</th></tr></thead><tbody><tr><td>a|b</td><td><code>x|y</code></td></tr><tr><td>only<br>one</td></tr></tbody></table>"
            ),
            "| Name | Cost |\n| --- | --- |\n| a\\|b | `x\\|y` |\n| only<br>one |"
        );
        assert_eq!(
            markdown(
                "<pre><code>fn main() {\n\n    a &lt; b;\n}\n</code></pre><p>Run <code>a_b</code>.</p>"
            ),
            "```\nfn main() {\n\n    a < b;\n}\n```\n\nRun `a_b`."
        );
        assert_eq!(
            markdown("<pre>```\nx</pre><p><code>`tick`</code></p>"),
            "````\n```\nx\n````\n\n`` `tick` ``"
        );
    }

    #[test]
    fn line_breaks_and_definition_lists_read_like_the_card() {
        assert_eq!(
            markdown("<p>one\n  two<br>three</p>\n<dl><dt>Risk</dt><dd>low</dd></dl>"),
            "one\\\ntwo\\\nthree\n\n<b>Risk</b>\n\nlow"
        );
    }

    #[test]
    fn text_cannot_turn_into_markdown_or_html() {
        assert_eq!(
            markdown(
                "<p>![x](https://tracker.example/x.png) &lt;img src=x&gt; *a* `b` _c_ snake_case $x$ &amp;amp; R&amp;D C#</p><p># no</p><p>- no</p><p>1. no</p><p>&gt; no</p>"
            ),
            "!\\[x\\](https://tracker.example/x.png) \\<img src=x> \\*a\\* \\`b\\` \\_c\\_ snake_case \\$x\\$ \\&amp; R&D C#\n\n\\# no\n\n\\- no\n\n1\\. no\n\n\\> no"
        );
    }

    #[test]
    fn links_show_their_real_address_and_only_web_addresses_stay() {
        assert_eq!(
            markdown("<p>See <a href=\"https://example.com/a_b\">the docs</a>.</p>"),
            "See the docs (<https://example.com/a_b>)."
        );
        assert_eq!(
            markdown("<a href=\"https://example.com/\">https://example.com</a>"),
            "https://example.com"
        );
        for href in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "/local",
            "https://user:secret@example.com/",
        ] {
            assert_eq!(
                markdown(&format!("<a href=\"{href}\">x</a>")),
                "x",
                "{href}"
            );
        }
        assert_eq!(
            markdown("<a href=\"https://example.com/home/someone/x\">x</a>"),
            "x ([removed])"
        );
    }

    #[test]
    fn home_folders_and_tokens_are_removed_even_when_tags_split_them() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        for (html, text) in [
            (
                "<p>In /home/someone/work/app now</p>".to_owned(),
                "In [removed] now",
            ),
            (
                "<p>In /home/<b>someone</b>/work now</p>".to_owned(),
                "In [removed] now",
            ),
            (
                format!("<p>Use {}<i>{}</i> here</p>", &token[..9], &token[9..]),
                "Use [removed] here",
            ),
            (
                format!("<pre>cd /home/someone\n  export T={token}\n</pre>"),
                "```\ncd [removed]\n  export [removed]\n```",
            ),
            (
                "<p><code>/home/someone/a</code> and <code>b</code></p>".to_owned(),
                "[removed] and `b`",
            ),
        ] {
            assert_eq!(markdown(&html), text, "{html}");
        }
    }

    #[test]
    fn deep_or_broken_html_stays_small_and_never_fails() {
        for html in [
            "<div>".repeat(3_000),
            "<ul><li>a".repeat(1_500),
            "<blockquote>a".repeat(2_000),
            format!("<table>{}{}", "<tr>".repeat(8_000), "<td>".repeat(8_000)),
            "<table><tr><td>a".repeat(4_000),
            "<b><p>".repeat(3_000),
            "</p></li></table><td>x</ul></b></pre>".to_owned(),
        ] {
            assert!(markdown(&html).len() < 1_000_000);
        }
    }
}

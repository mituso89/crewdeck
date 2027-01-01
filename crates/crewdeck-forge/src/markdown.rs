use crewdeck_types::{Card, CardShape};
use dom_query::{Document, NodeRef};
use url::Url;

use crate::text::{REMOVED, private_parts};

const FOOTER: &str = "This is a read-only copy of a card from crewdeck. Answers and comments on this page do not reach crewdeck.";
const NO_PICTURE: &str = " (picture not included)";
const NO_FORMULA: &str = " (formula not included)";
const QUOTE: &str = "> ";
const DEEPEST_INDENT: usize = 6;
const DEEPEST_MARKS: usize = 3;
const LARGEST_NUMBER: usize = 99_999;
const SPANNED_COLUMNS: usize = 40;
const SPANNED_ROWS: usize = 100;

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
        marks: Vec::new(),
        text: text.to_owned(),
    }];
    without_empty(lines(runs, homes, Place::Block)).join(" ")
}

pub(crate) fn html_to_markdown(html: &str, homes: &[String]) -> String {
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
    marks: Vec<&'static str>,
    text: String,
}

struct Indent {
    marker: Option<String>,
    label: Option<String>,
    rest: String,
    number: Option<usize>,
    apart: bool,
}

struct Numbers {
    next: usize,
    down: bool,
    kind: char,
    shown: Option<usize>,
    mark: char,
}

impl Numbers {
    fn take(&mut self, value: Option<usize>) -> usize {
        let number = value.unwrap_or(self.next);
        self.next = if self.down {
            number.saturating_sub(1)
        } else {
            number + 1
        };
        number
    }

    fn continues_with(&mut self, number: usize) -> bool {
        let continues = self.shown.is_some_and(|shown| shown + 1 == number);
        if self.shown.is_some() && !continues {
            self.mark = other_mark(self.mark);
        }
        continues
    }
}

struct Table {
    depth: usize,
    rows: Vec<Vec<String>>,
    column: usize,
    spans: [usize; SPANNED_COLUMNS],
}

impl Table {
    fn new() -> Self {
        Self {
            depth: 1,
            rows: Vec::new(),
            column: 0,
            spans: [0; SPANNED_COLUMNS],
        }
    }

    fn start_row(&mut self) {
        self.rows.push(Vec::new());
        self.column = 0;
        for left in &mut self.spans {
            *left = left.saturating_sub(1);
        }
    }

    fn place(&mut self, cell: String, columns: usize, rows: usize) {
        let Some(row) = self.rows.last_mut() else {
            return;
        };
        while self.spans.get(self.column).is_some_and(|left| *left > 0) {
            self.column += 1;
        }
        row.resize(self.column, String::new());
        row.push(cell);
        let end = self
            .column
            .saturating_add(columns)
            .min(SPANNED_COLUMNS)
            .max(self.column + 1);
        for left in self.spans.iter_mut().take(end).skip(self.column) {
            *left = rows.max(*left);
        }
        self.column = end;
    }
}

struct Writer<'a> {
    homes: &'a [String],
    out: String,
    runs: Vec<Run>,
    link_start: (usize, usize),
    lists: Vec<Option<Numbers>>,
    last_mark: char,
    indents: Vec<Indent>,
    after_item: bool,
    table: Option<Table>,
    skipped: usize,
    pre: usize,
    code: usize,
    bold: usize,
    marks: Vec<&'static str>,
    heading: usize,
}

impl<'a> Writer<'a> {
    fn new(homes: &'a [String]) -> Self {
        Self {
            homes,
            out: String::new(),
            runs: Vec::new(),
            link_start: (0, 0),
            lists: Vec::new(),
            last_mark: ')',
            indents: Vec::new(),
            after_item: false,
            table: None,
            skipped: 0,
            pre: 0,
            code: 0,
            bold: 0,
            marks: Vec::new(),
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
        if self.skipped == 0 {
            match name {
                "img" | "svg" => self.push(Style::Fixed, NO_PICTURE),
                "math" => self.push(Style::Fixed, NO_FORMULA),
                _ => {}
            }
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
            "a" => {
                self.link_start = self
                    .runs
                    .last()
                    .map_or((0, 0), |last| (self.runs.len() - 1, last.text.len()));
            }
            "b" | "strong" | "dt" => self.bold += 1,
            "del" | "s" | "strike" => self.marks.push("del"),
            "sup" => self.marks.push("sup"),
            "sub" => self.marks.push("sub"),
            "input" if is_checkbox(node) => {
                let done = node.has_attr("checked");
                self.push(Style::Fixed, if done { " [x] " } else { " [ ] " });
            }
            "code" | "kbd" | "samp" => self.code += 1,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.heading += 1,
            "pre" => self.pre += 1,
            "ul" => self.lists.push(None),
            "ol" => self.open_numbers(node),
            "li" => self.open_item(node),
            "blockquote" => self.indent(QUOTE.to_owned(), QUOTE.to_owned()),
            "hr" if self.table.is_none() => self.block("---"),
            "table" => match &mut self.table {
                Some(table) => table.depth += 1,
                None => self.table = Some(Table::new()),
            },
            "thead" | "tbody" | "tfoot" => {
                if let Some(table) = self.outer_table() {
                    table.spans.fill(0);
                }
            }
            "tr" => {
                if let Some(table) = self.outer_table() {
                    table.start_row();
                }
            }
            "td" | "th" | "caption" if self.outer_table().is_some() => {
                self.take_runs();
            }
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
            "td" | "th" => self.close_cell(node),
            "caption" if self.outer_table().is_some() => {
                let lines = self.take_lines(Place::Block);
                self.paragraphs(lines);
            }
            _ if is_block(name) => self.end_block(),
            _ => {}
        }
        match name {
            "b" | "strong" | "dt" => self.bold -= 1,
            "del" | "s" | "strike" | "sup" | "sub" => {
                self.marks.pop();
            }
            "code" | "kbd" | "samp" => self.code -= 1,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.heading -= 1,
            "pre" => self.pre -= 1,
            "ul" | "ol" => {
                if let Some(Some(numbers)) = self.lists.pop() {
                    self.last_mark = numbers.mark;
                }
            }
            "li" if self.table.is_none() => self.close_item(),
            "blockquote" if self.table.is_none() => {
                self.indents.pop();
            }
            "table" => self.close_table(),
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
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
        let marks = &self.marks[..self.marks.len().min(DEEPEST_MARKS)];
        match self.runs.last_mut() {
            Some(last) if last.style == style && last.marks == marks => last.text.push_str(text),
            _ => self.runs.push(Run {
                style,
                marks: marks.to_vec(),
                text: text.to_owned(),
            }),
        }
    }

    fn address(&mut self, href: Option<&str>) {
        let Some(url) = href.and_then(web_address) else {
            return;
        };
        if self.text_is_address(&url) {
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

    fn text_is_address(&mut self, url: &str) -> bool {
        let (first, from) = self.link_start;
        let mut text = String::new();
        let mut marks = None;
        for (index, run) in self.runs.iter().enumerate().skip(first) {
            let own = &run.text[if index == first { from } else { 0 }..];
            if own.is_empty() {
                continue;
            }
            if *marks.get_or_insert_with(|| run.marks.clone()) != run.marks {
                return false;
            }
            text.push_str(own);
        }
        let shown = text.trim();
        if shown != url && Some(shown) != url.strip_suffix('/') {
            return false;
        }
        if let Some(run) = self.runs.get_mut(first) {
            run.text.truncate(from);
        }
        self.runs.truncate(first + 1);
        let start = text.len() - text.trim_start().len();
        let end = start + shown.len();
        for (style, part) in [
            (Style::Plain, &text[..start]),
            (Style::Address, shown),
            (Style::Plain, &text[end..]),
        ] {
            if !part.is_empty() {
                self.runs.push(Run {
                    style,
                    marks: marks.clone().unwrap_or_default(),
                    text: part.to_owned(),
                });
            }
        }
        true
    }

    fn open_numbers(&mut self, list: &NodeRef<'_>) {
        let down = list.has_attr("reversed");
        let next = list_number(list, "start").unwrap_or_else(|| {
            if down {
                list.children_it(false)
                    .filter(|item| item.node_name().is_some_and(|name| name.as_ref() == "li"))
                    .count()
            } else {
                1
            }
        });
        let mark = if self.after_item {
            other_mark(self.last_mark)
        } else {
            '.'
        };
        self.lists.push(Some(Numbers {
            next,
            down,
            kind: list_kind(list).unwrap_or('1'),
            shown: None,
            mark,
        }));
    }

    fn open_item(&mut self, item: &NodeRef<'_>) {
        let in_table = self.table.is_some();
        let Some(Some(numbers)) = self.lists.last_mut() else {
            if in_table {
                self.push(Style::Plain, "- ");
            } else {
                self.indent("- ".to_owned(), "  ".to_owned());
            }
            return;
        };
        let number = numbers.take(list_number(item, "value"));
        let kind = list_kind(item).unwrap_or(numbers.kind);
        if in_table {
            self.push(Style::Plain, &format!("{}. ", counter(number, kind)));
            return;
        }
        if kind != '1' {
            self.indent("- ".to_owned(), "  ".to_owned());
            if let Some(indent) = self.indents.last_mut() {
                indent.label = Some(format!("{}. ", counter(number, kind)));
            }
            return;
        }
        let apart = !numbers.continues_with(number) && number != 1;
        let marker = format!("{number}{} ", numbers.mark);
        let rest = " ".repeat(marker.len());
        self.indent(marker, rest);
        if let Some(indent) = self.indents.last_mut() {
            indent.number = Some(number);
            indent.apart = apart;
        }
    }

    fn close_item(&mut self) {
        let shown = self
            .indents
            .pop()
            .filter(|indent| indent.marker.is_none())
            .and_then(|indent| indent.number);
        if let Some(Some(numbers)) = self.lists.last_mut() {
            numbers.shown = shown.or(numbers.shown);
        }
    }

    fn indent(&mut self, marker: String, rest: String) {
        if self.table.is_some() {
            return;
        }
        self.label_alone();
        let deep = self.indents.len() >= DEEPEST_INDENT;
        self.indents.push(Indent {
            marker: (!deep).then_some(marker),
            label: None,
            rest: if deep { String::new() } else { rest },
            number: None,
            apart: false,
        });
    }

    fn take_label(&mut self) -> Option<String> {
        self.indents.last_mut()?.label.take()
    }

    fn label_alone(&mut self) {
        if let Some(label) = self.take_label() {
            self.block(label.trim_end());
        }
    }

    fn outer_table(&mut self) -> Option<&mut Table> {
        self.table.as_mut().filter(|table| table.depth == 1)
    }

    fn close_cell(&mut self, node: &NodeRef<'_>) {
        if self.outer_table().is_none() {
            self.push(Style::Plain, "\n");
            return;
        }
        let cell = without_empty(self.take_lines(Place::Cell)).join("<br>");
        let columns = attr_number(node, "colspan").unwrap_or(1);
        let rows = match attr_number(node, "rowspan") {
            Some(0) => SPANNED_ROWS,
            rows => rows.unwrap_or(1).min(SPANNED_ROWS),
        };
        if let Some(table) = self.outer_table() {
            table.place(cell, columns, rows);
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
        self.take_runs();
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

    fn take_runs(&mut self) -> Vec<Run> {
        self.link_start = (0, 0);
        std::mem::take(&mut self.runs)
    }

    fn take_lines(&mut self, place: Place) -> Vec<String> {
        lines(self.take_runs(), self.homes, place)
    }

    fn end_block(&mut self) {
        if self.table.is_some() {
            self.push(Style::Plain, "\n");
            return;
        }
        if self.pre > 0 {
            self.code_block();
            return;
        }
        let lines = self.take_lines(Place::Block);
        self.paragraphs(lines);
    }

    fn code_block(&mut self) {
        let mut code = String::new();
        for run in without_private_runs(self.take_runs(), self.homes) {
            let text = run.text.replace('\r', "\n");
            if text.trim().is_empty() {
                code.push_str(&text);
            } else {
                open_marks(&mut code, &run.marks);
                code.push_str(&text);
                close_marks(&mut code, &run.marks);
            }
        }
        let code = code.trim_end().trim_start_matches('\n');
        if !code.is_empty() {
            let fence = "`".repeat(longest_backticks(code).max(2) + 1);
            self.block(&format!("{fence}\n{code}\n{fence}"));
        }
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
                let label = self.take_label().unwrap_or_default();
                self.block(&format!("{label}{}", paragraph.join("\\\n")));
            }
        }
    }

    fn block(&mut self, text: &str) {
        self.label_alone();
        let mut starting = self
            .indents
            .iter()
            .take(DEEPEST_INDENT)
            .filter(|indent| indent.marker.is_some())
            .peekable();
        let starts_item = starting
            .peek()
            .is_some_and(|indent| indent.marker.as_deref() != Some(QUOTE));
        let close = self.after_item && starts_item && starting.all(|indent| !indent.apart);
        if !self.out.is_empty() {
            self.out.push('\n');
            if !close {
                let open = self
                    .indents
                    .iter()
                    .take(DEEPEST_INDENT)
                    .take_while(|indent| indent.marker.is_none())
                    .map(|indent| indent.rest.as_str())
                    .collect::<String>();
                self.out.push_str(open.trim_end());
                self.out.push('\n');
            }
        }
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                self.out.push('\n');
            }
            for indent in self.indents.iter_mut().take(DEEPEST_INDENT) {
                let marker = indent.marker.take();
                self.out.push_str(marker.as_deref().unwrap_or(&indent.rest));
            }
            self.out.push_str(line);
        }
        self.after_item = !self.indents.is_empty();
    }
}

fn other_mark(mark: char) -> char {
    if mark == '.' { ')' } else { '.' }
}

fn attr_number(node: &NodeRef<'_>, name: &str) -> Option<usize> {
    let value = node.attr(name)?;
    let value = value.trim_ascii_start();
    let value = value.strip_prefix('+').unwrap_or(value);
    let end = value
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(value.len());
    value[..end].parse().ok()
}

fn list_number(node: &NodeRef<'_>, name: &str) -> Option<usize> {
    attr_number(node, name).filter(|number| *number <= LARGEST_NUMBER)
}

fn list_kind(node: &NodeRef<'_>) -> Option<char> {
    let kind = node.attr("type")?;
    matches!(&*kind, "1" | "a" | "A" | "i" | "I")
        .then(|| kind.chars().next())
        .flatten()
}

fn counter(number: usize, kind: char) -> String {
    let small = match kind {
        'a' | 'A' if number > 0 => letters(number),
        'i' | 'I' if (1..4_000).contains(&number) => roman(number),
        _ => number.to_string(),
    };
    if kind.is_ascii_uppercase() {
        small.to_ascii_uppercase()
    } else {
        small
    }
}

fn letters(mut number: usize) -> String {
    let mut letters = Vec::new();
    while number > 0 {
        number -= 1;
        letters.extend(('a'..='z').nth(number % 26));
        number /= 26;
    }
    letters.iter().rev().collect()
}

fn roman(mut number: usize) -> String {
    let mut roman = String::new();
    for (value, sign) in [
        (1_000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ] {
        roman.push_str(&sign.repeat(number / value));
        number %= value;
    }
    roman
}

fn is_checkbox(node: &NodeRef<'_>) -> bool {
    node.attr("type")
        .is_some_and(|kind| kind.eq_ignore_ascii_case("checkbox"))
}

fn open_marks(out: &mut String, marks: &[&str]) {
    for mark in marks {
        out.push_str(&format!("<{mark}>"));
    }
}

fn close_marks(out: &mut String, marks: &[&str]) {
    for mark in marks.iter().rev() {
        out.push_str(&format!("</{mark}>"));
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
            | "button"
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
            | "legend"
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
    .then(|| url.as_str().to_owned())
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
                line.push(run.style, &run.marks, part);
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
                    marks: run.marks.clone(),
                    text: text[at..part.start].to_owned(),
                });
                kept.push(Run {
                    style: Style::Fixed,
                    marks: run.marks.clone(),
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
            marks: run.marks,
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

    fn push(&mut self, style: Style, marks: &[&str], part: &str) {
        let words = part.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        if words.is_empty() {
            self.space |= !part.is_empty();
            return;
        }
        if (self.space || part.starts_with(is_space)) && !self.text.is_empty() {
            self.text.push(' ');
        }
        self.space = part.ends_with(is_space);
        open_marks(&mut self.text, marks);
        match style {
            Style::Plain => {
                let starts_line = self.text.is_empty() && self.place == Place::Block;
                self.text.push_str(&escape_text(&words, starts_line));
            }
            Style::Bold => {
                self.text.push_str("<b>");
                self.text.push_str(&escape_text(&words, false));
                self.text.push_str("</b>");
            }
            Style::Code => self.push_code(&words),
            Style::Address => self.text.push_str(&web_link(&words)),
            Style::Fixed => self.text.push_str(&words),
        }
        close_marks(&mut self.text, marks);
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

fn escape_text(text: &str, starts_line: bool) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut done = 0;
    for (at, mark) in text.match_indices("://") {
        if at < done {
            continue;
        }
        let before = text[done..at].trim_end_matches(|ch: char| ch.is_ascii_alphabetic());
        let start = done + before.len();
        if !["http", "https", "ftp"]
            .iter()
            .any(|scheme| text[start..at].eq_ignore_ascii_case(scheme))
        {
            continue;
        }
        let word = &text[start..];
        let address = without_punctuation(&word[..word.find(ends_address).unwrap_or(word.len())]);
        if start + address.len() <= at + mark.len() {
            continue;
        }
        escaped.push_str(&escape(before, starts_line && done == 0));
        escaped.push_str(&web_link(address));
        done = start + address.len();
    }
    escaped.push_str(&escape(&text[done..], starts_line && done == 0));
    escaped
}

fn ends_address(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(
            ch,
            '<' | '>'
                | '"'
                | '`'
                | '\u{ad}'
                | '\u{61c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
        )
}

fn without_punctuation(address: &str) -> &str {
    let mut unopened = [('(', ')'), ('[', ']'), ('{', '}')].map(|(open, close)| {
        let closed = address.matches(close).count();
        (close, closed.saturating_sub(address.matches(open).count()))
    });
    address.trim_end_matches(|ch: char| {
        if let Some((_, left)) = unopened
            .iter_mut()
            .find(|(close, left)| *close == ch && *left > 0)
        {
            *left -= 1;
            return true;
        }
        matches!(
            ch,
            '.' | ','
                | ':'
                | ';'
                | '!'
                | '?'
                | '\''
                | '*'
                | '…'
                | '”'
                | '’'
                | '»'
                | '。'
                | '、'
                | '，'
        )
    })
}

fn web_link(address: &str) -> String {
    let mut link = String::with_capacity(address.len() + 2);
    link.push('<');
    for (at, ch) in address.char_indices() {
        match ch {
            '|' => link.push_str("%7C"),
            '&' if starts_entity(&address[at + 1..]) => link.push_str("&amp;"),
            _ => link.push(ch),
        }
    }
    link.push('>');
    link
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
            '.' if text[..at].ends_with("www") => true,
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
            together: Vec::new(),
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
            "Before (picture not included) after\n\n(picture not included)"
        );
    }

    #[test]
    fn text_next_to_a_placeholder_cannot_make_it_a_link_or_a_picture() {
        for (html, text) in [
            (
                "<p>!<img>(https://tracker.example/x.png)</p>",
                "! (picture not included)(<https://tracker.example/x.png>)",
            ),
            (
                "<img>(https://evil.example)",
                "(picture not included)(<https://evil.example>)",
            ),
            (
                "<p><img src=\"chart.png\">: https://ci.example/run/7</p>",
                "(picture not included): <https://ci.example/run/7>",
            ),
            (
                "<p>[a]<img>[b]<math></math>(https://evil.example)</p>",
                "\\[a\\] (picture not included)\\[b\\] (formula not included)(<https://evil.example>)",
            ),
            (
                "<p>www.example.com<img></p>",
                "www\\.example.com (picture not included)",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn quotes_start_and_end_where_the_card_shows_them() {
        for (html, text) in [
            (
                "<blockquote>Keep Redis</blockquote><blockquote>Drop Redis</blockquote>",
                "> Keep Redis\n\n> Drop Redis",
            ),
            (
                "<blockquote><ul><li>a</li></ul></blockquote><blockquote>b</blockquote>",
                "> - a\n\n> b",
            ),
            (
                "<blockquote><p>a</p><p>b</p><ul><li>c</li><li>d</li></ul></blockquote><p>e</p>",
                "> a\n>\n> b\n> - c\n> - d\n\ne",
            ),
            (
                "<blockquote>a<blockquote>b</blockquote><blockquote>c</blockquote></blockquote>",
                "> a\n>\n> > b\n>\n> > c",
            ),
            (
                "<ul><li><blockquote>a</blockquote><blockquote>b</blockquote></li><li>c</li></ul>",
                "- > a\n\n  > b\n- c",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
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
    fn spanned_cells_keep_later_values_under_their_header() {
        for (rows, text) in [
            (
                "<tr><th>Store</th><th>Read</th><th>Write</th></tr><tr><td rowspan=\"2\">Redis</td><td>1</td><td>2</td></tr><tr><td>3</td><td>4</td></tr><tr><td>Disk</td><td>5</td><td>6</td></tr>",
                "| Store | Read | Write |\n| --- | --- | --- |\n| Redis | 1 | 2 |\n|  | 3 | 4 |\n| Disk | 5 | 6 |",
            ),
            (
                "<tr><th colspan=\"2\">Name</th><th>Cost</th></tr><tr><td>a</td><td>b</td><td>7</td></tr><tr><td colspan=\"100\">total</td></tr>",
                "| Name |  | Cost |\n| --- | --- | --- |\n| a | b | 7 |\n| total |",
            ),
            (
                "<tr><th>A</th><th>B</th><th>C</th></tr><tr><td>1</td><td rowspan=\"2\" colspan=\"1\">2</td><td>3</td></tr><tr><td>4</td><td>5</td></tr>",
                "| A | B | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n| 4 |  | 5 |",
            ),
            (
                "<thead><tr><th rowspan=\"5\">A</th><th>B</th></tr></thead><tbody><tr><td rowspan=\"0\">1</td><td>2</td></tr><tr><td>3</td></tr></tbody><tbody><tr><td>4</td><td>5</td></tr></tbody>",
                "| A | B |\n| --- | --- |\n| 1 | 2 |\n|  | 3 |\n| 4 | 5 |",
            ),
        ] {
            assert_eq!(markdown(&format!("<table>{rows}</table>")), text, "{rows}");
        }
    }

    #[test]
    fn numbered_lists_show_the_numbers_of_the_card() {
        for (html, text) in [
            ("<ol start=\"3\"><li>c</li><li>d</li></ol>", "3. c\n4. d"),
            (
                "<ol><li>a</li><li value=\"5\">e</li><li>f</li><li value=\"9\">i</li></ol>",
                "1. a\n\n5) e\n6) f\n\n9. i",
            ),
            (
                "<ol reversed><li>c</li><li>b</li><li>a</li></ol>",
                "3. c\n\n2) b\n1. a",
            ),
            ("<ol><li>a</li></ol><ol><li>b</li></ol>", "1. a\n1) b"),
            ("<ol><li>a</li><li></li><li>c</li></ol>", "1. a\n\n3) c"),
            (
                "<ul><li>Then<ol start=\"3\"><li>c</li></ol></li></ul>",
                "- Then\n\n  3. c",
            ),
            (
                "<table><tr><td><ol start=\"3\"><li>c</li><li>d</li></ol></td></tr></table>",
                "| 3. c<br>4. d |\n| --- |",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn struck_text_stays_struck() {
        for (html, text) in [
            (
                "<p>Use <s>Redis</s> <del>a*b</del> <strike><code>x</code></strike> disk</p>",
                "Use <del>Redis</del> <del>a\\*b</del> <del>`x`</del> disk",
            ),
            (
                "<table><tr><td><del>old|new</del></td></tr></table>",
                "| <del>old\\|new</del> |\n| --- |",
            ),
            (
                "<pre>a\n<del>b</del>\nc /home/<del>someone</del>/x</pre>",
                "```\na\n<del>b</del>\nc [removed]\n```",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn raised_and_lowered_text_stays_apart_from_its_number() {
        for (html, text) in [
            (
                "<p>10<sup>6</sup> rows, 2<sup>10</sup> keys, H<sub>2</sub>O</p>",
                "10<sup>6</sup> rows, 2<sup>10</sup> keys, H<sub>2</sub>O",
            ),
            (
                "<p>10<sup>2<sup>3</sup></sup> <s>5<sup>2</sup></s></p>",
                "10<sup>2</sup><sup><sup>3</sup></sup> <del>5</del><del><sup>2</sup></del>",
            ),
            (
                "<table><tr><td>10<sup>6</sup></td></tr></table>",
                "| 10<sup>6</sup> |\n| --- |",
            ),
            (
                "<pre>10<sup>6</sup> /home/<sup>someone</sup>/x</pre>",
                "```\n10<sup>6</sup> [removed]\n```",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn lettered_and_roman_lists_show_the_marks_of_the_card() {
        for (html, text) in [
            (
                "<ol type=\"A\"><li>Redis</li><li><b>Disk</b></li></ol>",
                "- A. Redis\n- B. <b>Disk</b>",
            ),
            (
                "<ol type=\"a\" start=\"26\"><li>z</li><li>next</li><li value=\"703\">far</li></ol>",
                "- z. z\n- aa. next\n- aaa. far",
            ),
            (
                "<ol type=\"i\" start=\"3\"><li>c</li><li>d</li><li value=\"1994\">y</li></ol>",
                "- iii. c\n- iv. d\n- mcmxciv. y",
            ),
            (
                "<ol type=\"I\" reversed><li>b</li><li>a</li></ol>",
                "- II. b\n- I. a",
            ),
            (
                "<ol type=\"A\"><li>\n<p>one</p><p>more</p></li><li><pre>x</pre></li><li><ol><li>y</li></ol></li></ol>",
                "- A. one\n\n  more\n- B.\n\n  ```\n  x\n  ```\n- C.\n  1. y",
            ),
            (
                "<ol><li>a</li><li type=\"A\">b</li><li>c</li></ol>",
                "1. a\n- B. b\n\n3) c",
            ),
            (
                "<table><tr><td><ol type=\"A\"><li>x</li><li>y</li></ol></td></tr></table>",
                "| A. x<br>B. y |\n| --- |",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn checklists_formulas_legends_and_buttons_keep_their_meaning() {
        for (html, text) in [
            (
                "<ul><li><input type=\"checkbox\" checked> Tests</li><li><INPUT TYPE=\"CheckBox\">Docs</li></ul><p>Sure<input type=\"checkbox\" checked></p><input value=\"x\">",
                "- [x] Tests\n- [ ] Docs\n\nSure [x]",
            ),
            (
                "<p>So <math><mi>x</mi><mo>=</mo><mn>2</mn></math> holds</p>",
                "So (formula not included) holds",
            ),
            (
                "<fieldset><legend>Risk</legend>low</fieldset><button>Keep</button><button>Drop</button>",
                "Risk\n\nlow\n\nKeep\n\nDrop",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn huge_spans_and_list_numbers_stay_small() {
        let huge = "9".repeat(18);
        let cell = format!("<td colspan=\"{huge}\" rowspan=\"{huge}\">a");
        for html in [
            format!("<table><tr>{cell}<tr><td>b</table>"),
            format!("<table><tr>{}</table>", cell.repeat(1_000)),
            format!(
                "<table><tr>{}{}</table>",
                "<td rowspan=\"65534\">a".repeat(1_000),
                "<tr><td>b".repeat(4_000)
            ),
            format!("<table>{}</table>", format!("<tr>{cell}").repeat(1_000)),
        ] {
            assert!(html.len() < 70_000);
            assert!(markdown(&html).len() < 700_000);
        }
        assert_eq!(
            markdown(&format!(
                "<ol start=\"{huge}\"><li>a</li><li value=\"{huge}\">b</li><li value=\"-4\">c</li></ol>"
            )),
            "1. a\n2. b\n3. c"
        );
        assert_eq!(
            markdown(&format!(
                "<ol type=\"A\" start=\"{huge}\"><li>a</li></ol><ol type=\"i\" start=\"99999\"><li>b</li></ol>"
            )),
            "- A. a\n- 99999. b"
        );
        for html in [
            "<sup>".repeat(10_000) + "x",
            "<sup><sub><s>".repeat(20) + &"<b>x</b>y".repeat(7_000),
            format!(
                "<ol type=\"i\">{}</ol>",
                "<li value=\"3888\">x".repeat(3_000)
            ),
            "<ol type=\"A\"><li>".repeat(3_000),
        ] {
            assert!(html.len() < 70_000);
            assert!(markdown(&html).len() < 1_000_000);
        }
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
            "!\\[x\\](<https://tracker.example/x.png>) \\<img src=x> \\*a\\* \\`b\\` \\_c\\_ snake_case \\$x\\$ \\&amp; R&D C#\n\n\\# no\n\n\\- no\n\n1\\. no\n\n\\> no"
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
            "<https://example.com>"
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
    fn addresses_in_text_link_to_what_the_card_shows() {
        for (html, text) in [
            (
                "<p>Run: https://ci.example/run/7<br>Next</p>",
                "Run: <https://ci.example/run/7>\\\nNext",
            ),
            (
                "<p>https://example.com/src/__tests__/a.ts and HTTP://example.com/~user/$a$/*[b]_</p>",
                "<https://example.com/src/__tests__/a.ts> and <HTTP://example.com/~user/$a$/*[b]_>",
            ),
            (
                "<p><b>see https://example.com/__a__</b>, git+ftp://example.com/_b</p>",
                "<b>see <https://example.com/__a__></b>, git+<ftp://example.com/_b>",
            ),
            (
                "<table><tr><td>https://example.com/a|b_</td><td>www.example.com/_a|b</td></tr></table>",
                "| <https://example.com/a%7Cb_> | www\\.example.com/\\_a\\|b |\n| --- | --- |",
            ),
            (
                "<a href=\"https://example.com/__a__\">https://example.com/__a__</a>",
                "<https://example.com/__a__>",
            ),
            (
                "<a href=\"https://example.com/?a|b&amp;copy;c\">x</a>",
                "x (<https://example.com/?a%7Cb&amp;copy;c>)",
            ),
            (
                "<p>www.example.com/~user/__x__<br><b>www.example.com/_a</b></p>",
                "www\\.example.com/\\~user/\\_\\_x\\_\\_\\\n<b>www\\.example.com/\\_a</b>",
            ),
            (
                "<p>(see https://example.com/a_(b)), \"https://example.com/c\". Or https://example.com/d?!</p>",
                "(see <https://example.com/a_(b)>), \"<https://example.com/c>\". Or <https://example.com/d>?!",
            ),
            (
                "<p>http:// and http://. xhttps://example.com/_a <code>https://example.com/_a</code></p><pre>https://example.com/_a</pre>",
                "http:// and http://. xhttps://example.com/\\_a `https://example.com/_a`\n\n```\nhttps://example.com/_a\n```",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn a_link_that_shows_its_address_never_loses_its_target() {
        for (html, text) in [
            (
                "<p>See <a href=\"https://en.wikipedia.org/wiki/Washington,_D.C.\">https://en.wikipedia.org/wiki/Washington,_D.C.</a></p>",
                "See <https://en.wikipedia.org/wiki/Washington,_D.C.>",
            ),
            (
                "<a href=\"https://github.com/o/r/pull/7\">https://github.com/o/r/pull/<b>7</b></a>",
                "<https://github.com/o/r/pull/7>",
            ),
            (
                "<a href=\"https://example.com/?a`b\">https://example.com/?a`b</a>",
                "<https://example.com/?a`b>",
            ),
            (
                "<a href=\"https://b.example/x\">https://a.example/?u=https://b.example/x</a>",
                "<https://a.example/?u=https://b.example/x> (<https://b.example/x>)",
            ),
            (
                "<p>See <a href=\"https://example.com/a\"> https://example.com/a </a>.</p>",
                "See <https://example.com/a> .",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn text_around_a_link_that_shows_its_address_stays_out_of_it() {
        let link = |url: &str| format!("<a href=\"{url}\">{url}</a>");
        let one = link("https://example.com/1");
        let two = link("https://example.com/2");
        for (html, text) in [
            (
                format!("{one}<span>open</span>"),
                "<https://example.com/1>open",
            ),
            (
                format!("<p>{one}'s README</p>"),
                "<https://example.com/1>'s README",
            ),
            (
                format!("<p>({one}) PR:{two}</p>"),
                "(<https://example.com/1>) PR:<https://example.com/2>",
            ),
            (
                format!("<p>{one},{two}{one}</p>"),
                "<https://example.com/1>,<https://example.com/2><https://example.com/1>",
            ),
            (
                format!(
                    "<p><s>{one}</s>x <a href=\"https://example.com/3\"><s>https://example.com/3</s></a>y</p>"
                ),
                "<del><https://example.com/1></del>x <del><https://example.com/3></del>y",
            ),
            (
                "<p>1<a href=\"https://example.com/4\">. x</a></p>".to_owned(),
                "1\\. x (<https://example.com/4>)",
            ),
            (
                format!("<table><tr><td>a{one}b</td></tr></table><pre>a{two}b</pre>"),
                "| a<https://example.com/1>b |\n| --- |\n\n```\nahttps://example.com/2b\n```",
            ),
        ] {
            assert_eq!(markdown(&html), text, "{html}");
        }
    }

    #[test]
    fn links_across_blocks_or_without_an_end_keep_their_address() {
        for (html, text) in [
            (
                "<p>some words <a href=\"https://example.com/1\">x</p><p>https://example.com/1</a>open</p>",
                "some words x (<https://example.com/1>)\n\n<https://example.com/1>open",
            ),
            (
                "<p>\u{e9}\u{e9}</p>\u{e9}<a href=\"https://example.com/1\"><div>\u{e9}</div>https://example.com/1</a>open",
                "\u{e9}\u{e9}\n\n\u{e9}\n\n\u{e9}\n\n<https://example.com/1>open",
            ),
            (
                "<p>see <a href=\"https://example.com/1\">https://example.com/1",
                "see <https://example.com/1>",
            ),
            (
                "a <a href=\"https://example.com/1\">b<marquee><a href=\"https://example.com/2\">https://example.com/2</a></marquee>c</a>d",
                "a b<https://example.com/2>c (<https://example.com/1>)d",
            ),
            (
                "long text <a href=\"https://example.com/1\"><table><tr><td>x</a></td></tr></table>y",
                "long text\n\n| x |\n| --- |\n\ny (<https://example.com/1>)",
            ),
        ] {
            assert_eq!(markdown(html), text, "{html}");
        }
    }

    #[test]
    fn private_text_across_a_link_that_shows_its_address_is_removed() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        for (html, text) in [
            (
                "<p>/home/someone/<a href=\"https://example.com/1\">https://example.com/1</a>x now</p>".to_owned(),
                "[removed] now",
            ),
            (
                "<p><a href=\"https://example.com/home/\">https://example.com/home/</a>someone/x now</p>".to_owned(),
                "<https://example.com>[removed] now",
            ),
            (
                "<p><a href=\"https://example.com/home/someone/x\">https://example.com/home/someone/x</a>y</p>".to_owned(),
                "<https://example.com>[removed]",
            ),
            (
                format!("<p><a href=\"https://example.com/?t={token}\">https://example.com/?t={token}</a>y now</p>"),
                "[removed] now",
            ),
        ] {
            assert_eq!(markdown(&html), text, "{html}");
        }
    }

    #[test]
    fn titles_and_options_keep_their_addresses() {
        let shape = CardShape::Decision {
            options: vec![DecisionOption {
                id: "a".to_owned(),
                label: "Use https://example.com/__a__.".to_owned(),
                recommended: true,
            }],
            answer: None,
            expired_at_ms: None,
        };
        let text = card_markdown(
            &card("Is https://example.com/~b ok?", "<p>x</p>", shape),
            &[],
        );
        assert!(
            text.starts_with("# Is <https://example.com/~b> ok?\n"),
            "{text}"
        );
        assert!(
            text.contains("\n- Use <https://example.com/__a__>. (recommended)\n"),
            "{text}"
        );
    }

    #[test]
    fn an_address_cannot_leave_its_brackets_or_keep_private_text() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        for (html, text) in [
            (
                "<p>https://example.com/a&gt;&lt;img src=x&gt;*b*</p>".to_owned(),
                "<https://example.com/a>>\\<img src=x>\\*b\\*",
            ),
            (
                "<p>https://example.com/a&#10;[b](c)</p>".to_owned(),
                "<https://example.com/a>\\\n\\[b\\](c)",
            ),
            (
                "<p>https://example.com/a&#x202e;__b__&#x200b;`c`</p>".to_owned(),
                "<https://example.com/a>\u{202e}\\_\\_b\\_\\_\u{200b}\\`c\\`",
            ),
            (
                "<p>https://example.com/?a&amp;gt;b</p>".to_owned(),
                "<https://example.com/?a&amp;gt;b>",
            ),
            (
                "<p>https://example.com/home/someone/x now</p>".to_owned(),
                "<https://example.com>[removed] now",
            ),
            (
                format!("<p>https://example.com/?t={token} https://a:b@example.com/x</p>"),
                "[removed] [removed]",
            ),
        ] {
            assert_eq!(markdown(&html), text, "{html}");
        }
    }

    #[test]
    fn very_many_addresses_convert_quickly() {
        let started = std::time::Instant::now();
        for word in [
            "https://a.b/_ ",
            "https://a.b/_",
            "http://",
            "http://\"",
            "www.",
            "a://",
            ")",
            "&a",
        ] {
            let html = format!("<p>https://a{}</p>", word.repeat(64_000 / word.len()));
            assert!(markdown(&html).len() < 200_000, "{word}");
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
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

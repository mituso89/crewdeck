use crewdeck_types::{CardPurpose, HookMessage, HookResult, HookTask};
use serde_json::{Value, json};

use crate::Result;

const ADAPTIVE_CARD_TYPE: &str = "application/vnd.microsoft.card.adaptive";
const ADAPTIVE_CARD_SCHEMA: &str = "http://adaptivecards.io/schemas/adaptive-card.json";
const ADAPTIVE_CARD_VERSION: &str = "1.2";
const OPEN_LINK_LABEL: &str = "Open in browser";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageForm {
    Json,
    Slack,
    Teams,
}

impl MessageForm {
    pub fn body(self, message: &HookMessage) -> Result<String> {
        let body = match self {
            Self::Json => serde_json::to_string(message),
            Self::Slack => serde_json::to_string(&slack(&Summary::of(message))),
            Self::Teams => serde_json::to_string(&teams(&Summary::of(message))),
        }?;
        Ok(body)
    }
}

struct Summary<'a> {
    headline: String,
    lines: Vec<String>,
    url: Option<&'a str>,
}

impl<'a> Summary<'a> {
    fn of(message: &'a HookMessage) -> Self {
        match message {
            HookMessage::TaskStarted { data, .. } => Self::new(data, "started", None, None),
            HookMessage::CardWaiting { data, .. } => Self::new(
                &data.task,
                card_need(data.card.kind),
                Some(format!("Card: {}", data.card.title)),
                data.url.as_deref(),
            ),
            HookMessage::PullRequestOpened { data, .. } => {
                Self::new(&data.task, "opened a pull request", None, Some(&data.url))
            }
            HookMessage::CheckFailed { data, .. } => Self::new(
                &data.task,
                "reports that a check failed",
                Some(format!("Check: {}", data.check)),
                data.url.as_deref(),
            ),
            HookMessage::TaskFinished { data, .. } => Self::new(
                &data.task,
                result_words(data.result),
                None,
                data.url.as_deref(),
            ),
            HookMessage::CrewmateStopped { data, .. } => {
                Self::new(data, "has a crewmate that stopped", None, None)
            }
        }
    }

    fn new(task: &HookTask, what: &str, detail: Option<String>, url: Option<&'a str>) -> Self {
        let mut lines = vec![task.title.clone(), format!("Project: {}", task.project)];
        lines.extend(detail);
        Self {
            headline: format!("{} {what}", task.task),
            lines,
            url,
        }
    }
}

const fn card_need(kind: CardPurpose) -> &'static str {
    match kind {
        CardPurpose::Decision => "needs a decision",
        CardPurpose::Note => "has a note for you",
        CardPurpose::Permission => "needs your permission",
        CardPurpose::Merge => "needs a merge decision",
    }
}

const fn result_words(result: HookResult) -> &'static str {
    match result {
        HookResult::Landed => "landed",
        HookResult::Merged => "was merged",
        HookResult::Discarded => "was discarded",
        HookResult::Closed => "ended: its pull request was closed",
        HookResult::Cancelled => "was cancelled",
        HookResult::Done => "is done, with nothing to merge",
        HookResult::Failed => "failed",
        HookResult::Moved => "moved to another computer",
    }
}

fn slack(summary: &Summary<'_>) -> Value {
    let text = std::iter::once(summary.headline.as_str())
        .chain(summary.lines.iter().map(String::as_str))
        .chain(summary.url)
        .map(slack_escaped)
        .collect::<Vec<_>>()
        .join("\n");
    json!({ "text": text, "mrkdwn": false })
}

fn slack_escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn teams(summary: &Summary<'_>) -> Value {
    let mut body = vec![teams_line(&json!({
        "type": "TextRun",
        "text": summary.headline,
        "size": "Medium",
        "weight": "Bolder",
    }))];
    body.extend(
        summary
            .lines
            .iter()
            .map(|line| teams_line(&json!({ "type": "TextRun", "text": line }))),
    );
    let mut card = json!({
        "$schema": ADAPTIVE_CARD_SCHEMA,
        "type": "AdaptiveCard",
        "version": ADAPTIVE_CARD_VERSION,
        "body": body,
    });
    if let Some(url) = summary.url {
        card["actions"] = json!([{
            "type": "Action.OpenUrl",
            "title": OPEN_LINK_LABEL,
            "url": url,
        }]);
    }
    json!({
        "type": "message",
        "attachments": [{
            "contentType": ADAPTIVE_CARD_TYPE,
            "contentUrl": null,
            "content": card,
        }],
    })
}

fn teams_line(run: &Value) -> Value {
    json!({ "type": "RichTextBlock", "inlines": [run] })
}

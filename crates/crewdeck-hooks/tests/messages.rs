#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_hooks::{Error, MessageForm, Subject};
use crewdeck_types::{
    AgentKind, Card, CardId, CardPurpose, CardShape, CareLevel, FinishMode, HookMessage,
    HookResult, Project, ProjectId, Task, TaskId, TaskState, WorkerLocation,
};
use serde_json::{Value, json};

const AT_MS: i64 = 1_798_383_845_678;
const PULL_REQUEST: &str = "https://github.com/acme/free-qr/pull/8";
const PROJECT_FOLDER: &str = "/srv/secret-folder/free-qr";
const TASK_FOLDER: &str = "/var/secret-data/worktrees/task-12";
const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

fn project(name: &str) -> Project {
    Project {
        id: ProjectId::new(),
        name: name.to_owned(),
        repo_path: PROJECT_FOLDER.to_owned(),
        care: CareLevel::Default,
        worker_location: WorkerLocation::Local,
        reviewer_model: None,
        claude_builder_model: None,
        crew_agent: AgentKind::Claude,
        finish_mode: FinishMode::PullRequest,
        share_cards: false,
        created_at_ms: 0,
    }
}

fn task(title: &str) -> Task {
    Task {
        id: TaskId::new(),
        project_id: ProjectId::new(),
        title: title.to_owned(),
        brief: "the secret brief".to_owned(),
        state: TaskState::Running,
        number: 12,
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

fn card(purpose: CardPurpose, title: &str) -> Card {
    Card {
        id: CardId::new(),
        task_id: TaskId::new(),
        title: title.to_owned(),
        body_html: "<p>the secret card text</p>".to_owned(),
        shape: CardShape::Note,
        purpose,
        remember_command: Some("the secret command".to_owned()),
        created_at_ms: 0,
        resolved_at_ms: None,
        together: Vec::new(),
    }
}

fn subject(title: &str) -> Subject {
    Subject::new(
        &project("free qr"),
        &task(title),
        vec![TASK_FOLDER.to_owned()],
        AT_MS,
    )
    .unwrap()
}

fn all_messages(title: &str) -> [HookMessage; 6] {
    [
        subject(title).task_started(),
        subject(title)
            .card_waiting(
                &card(CardPurpose::Merge, "Merge \"Add dark mode\"?"),
                Some(PULL_REQUEST),
            )
            .unwrap(),
        subject(title).pull_request_opened(PULL_REQUEST).unwrap(),
        subject(title)
            .check_failed(&["cargo test --locked"], None)
            .unwrap(),
        subject(title)
            .task_finished(HookResult::Merged, Some(PULL_REQUEST))
            .unwrap(),
        subject(title).crewmate_stopped(),
    ]
}

fn body(form: MessageForm, message: &HookMessage) -> Value {
    serde_json::from_str(&form.body(message).unwrap()).unwrap()
}

fn slack_text(message: &HookMessage) -> String {
    body(MessageForm::Slack, message)["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn teams_card(message: &HookMessage) -> Value {
    body(MessageForm::Teams, message)["attachments"][0]["content"].clone()
}

fn teams_lines(message: &HookMessage) -> Vec<String> {
    teams_card(message)["body"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["inlines"][0]["text"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn every_event_sends_its_short_facts_as_json() {
    let timestamp = "2026-12-27T15:04:05Z";
    let expected = [
        json!({
            "type": "task.started",
            "timestamp": timestamp,
            "data": { "project": "free qr", "task": "FQ-12", "title": "Add dark mode" },
        }),
        json!({
            "type": "card.waiting",
            "timestamp": timestamp,
            "data": {
                "project": "free qr",
                "task": "FQ-12",
                "title": "Add dark mode",
                "card": { "kind": "merge", "title": "Merge \"Add dark mode\"?" },
                "url": PULL_REQUEST,
            },
        }),
        json!({
            "type": "pull_request.opened",
            "timestamp": timestamp,
            "data": {
                "project": "free qr",
                "task": "FQ-12",
                "title": "Add dark mode",
                "url": PULL_REQUEST,
            },
        }),
        json!({
            "type": "check.failed",
            "timestamp": timestamp,
            "data": {
                "project": "free qr",
                "task": "FQ-12",
                "title": "Add dark mode",
                "check": "cargo test --locked",
            },
        }),
        json!({
            "type": "task.finished",
            "timestamp": timestamp,
            "data": {
                "project": "free qr",
                "task": "FQ-12",
                "title": "Add dark mode",
                "result": "merged",
                "url": PULL_REQUEST,
            },
        }),
        json!({
            "type": "crewmate.stopped",
            "timestamp": timestamp,
            "data": { "project": "free qr", "task": "FQ-12", "title": "Add dark mode" },
        }),
    ];

    let messages = all_messages("Add dark mode");
    for (message, expected) in messages.iter().zip(expected) {
        let sent = body(MessageForm::Json, message);
        assert_eq!(sent, expected);
        assert_eq!(
            &serde_json::from_value::<HookMessage>(sent).unwrap(),
            message
        );
    }
}

#[test]
fn a_finished_task_names_its_result() {
    for (result, word, sentence) in [
        (HookResult::Landed, "landed", "FQ-12 landed"),
        (HookResult::Merged, "merged", "FQ-12 was merged"),
        (HookResult::Discarded, "discarded", "FQ-12 was discarded"),
        (
            HookResult::Closed,
            "closed",
            "FQ-12 ended: its pull request was closed",
        ),
        (HookResult::Cancelled, "cancelled", "FQ-12 was cancelled"),
        (
            HookResult::Done,
            "done",
            "FQ-12 is done, with nothing to merge",
        ),
        (HookResult::Failed, "failed", "FQ-12 failed"),
        (
            HookResult::Moved,
            "moved",
            "FQ-12 moved to another computer",
        ),
    ] {
        let message = subject("Add dark mode")
            .task_finished(result, None)
            .unwrap();
        assert_eq!(body(MessageForm::Json, &message)["data"]["result"], word);
        assert_eq!(teams_lines(&message)[0], sentence);
    }
}

#[test]
fn a_waiting_card_says_what_it_needs() {
    for (purpose, kind, sentence) in [
        (CardPurpose::Decision, "decision", "FQ-12 needs a decision"),
        (CardPurpose::Note, "note", "FQ-12 has a note for you"),
        (
            CardPurpose::Permission,
            "permission",
            "FQ-12 needs your permission",
        ),
        (CardPurpose::Merge, "merge", "FQ-12 needs a merge decision"),
    ] {
        let message = subject("Add dark mode")
            .card_waiting(&card(purpose, "Which colour?"), None)
            .unwrap();
        assert_eq!(
            body(MessageForm::Json, &message)["data"]["card"],
            json!({ "kind": kind, "title": "Which colour?" })
        );
        assert_eq!(teams_lines(&message)[0], sentence);
    }
}

#[test]
fn no_form_carries_the_brief_the_card_text_a_command_or_a_folder() {
    for message in all_messages("Add dark mode") {
        for form in [MessageForm::Json, MessageForm::Slack, MessageForm::Teams] {
            let sent = form.body(&message).unwrap();
            assert!(!sent.contains("secret"), "{sent}");
        }
    }
}

#[test]
fn private_words_are_removed_from_every_text() {
    let subject = || {
        Subject::new(
            &project(&format!("free {TOKEN}")),
            &task(&format!("Use {TOKEN}\n now")),
            Vec::new(),
            AT_MS,
        )
        .unwrap()
    };
    let waiting = subject()
        .card_waiting(
            &card(CardPurpose::Decision, &format!("Keep {TOKEN}?")),
            None,
        )
        .unwrap();
    let failed = subject()
        .check_failed(&[&format!("deploy --token={TOKEN}")], None)
        .unwrap();

    let waiting = &body(MessageForm::Json, &waiting)["data"];
    assert_eq!(waiting["project"], "free [removed]");
    assert_eq!(waiting["title"], "Use [removed] now");
    assert_eq!(waiting["card"]["title"], "Keep [removed]");
    assert_eq!(
        body(MessageForm::Json, &failed)["data"]["check"],
        "deploy [removed]"
    );
}

#[test]
fn the_project_and_task_folders_are_removed_from_every_text() {
    for folder in [PROJECT_FOLDER, TASK_FOLDER] {
        let subject = || {
            Subject::new(
                &project(&format!("free {folder}")),
                &task(&format!("Fix the build in {folder}/src now")),
                vec![TASK_FOLDER.to_owned()],
                AT_MS,
            )
            .unwrap()
        };
        let waiting = subject()
            .card_waiting(
                &card(CardPurpose::Decision, &format!("Delete {folder}/old ?")),
                None,
            )
            .unwrap();
        let failed = subject()
            .check_failed(&[&format!("make -C {folder} test")], None)
            .unwrap();

        assert_eq!(
            body(MessageForm::Json, &waiting)["data"],
            json!({
                "project": "free [removed]",
                "task": "F/-12",
                "title": "Fix the build in [removed] now",
                "card": { "kind": "decision", "title": "Delete [removed] ?" },
            })
        );
        assert_eq!(
            body(MessageForm::Json, &failed)["data"]["check"],
            "make -C [removed] test"
        );
        for message in [&waiting, &failed] {
            for form in [MessageForm::Slack, MessageForm::Teams] {
                let sent = form.body(message).unwrap();
                assert!(!sent.contains("secret"), "{sent}");
            }
        }
    }
}

#[test]
fn an_empty_optional_link_is_left_out() {
    for empty in ["", " \n "] {
        let messages = [
            subject("Add dark mode")
                .card_waiting(&card(CardPurpose::Note, "Done"), Some(empty))
                .unwrap(),
            subject("Add dark mode")
                .check_failed(&["cargo test"], Some(empty))
                .unwrap(),
            subject("Add dark mode")
                .task_finished(HookResult::Landed, Some(empty))
                .unwrap(),
        ];
        for message in &messages {
            assert_eq!(body(MessageForm::Json, message)["data"].get("url"), None);
        }
    }
}

#[test]
fn a_link_loses_its_sign_in() {
    let message = subject("Add dark mode")
        .pull_request_opened("https://someone:hunter2@git.example.test/pull/8")
        .unwrap();
    assert_eq!(
        body(MessageForm::Json, &message)["data"]["url"],
        "https://git.example.test/pull/8"
    );
}

#[test]
fn a_link_that_is_not_a_web_address_is_refused() {
    assert!(matches!(
        subject("Add dark mode").pull_request_opened("javascript:alert(1)"),
        Err(Error::LinkScheme(scheme)) if scheme == "javascript"
    ));
    assert!(matches!(
        subject("Add dark mode").task_finished(HookResult::Merged, Some("pull/8")),
        Err(Error::Link(_))
    ));
    assert!(matches!(
        subject("Add dark mode").card_waiting(
            &card(CardPurpose::Note, "Done"),
            Some("file:///srv/report")
        ),
        Err(Error::LinkScheme(scheme)) if scheme == "file"
    ));
    assert!(matches!(
        subject("Add dark mode").check_failed(&["cargo test"], Some("file:///srv/report")),
        Err(Error::LinkScheme(scheme)) if scheme == "file"
    ));
    assert!(matches!(
        subject("Add dark mode").pull_request_opened(""),
        Err(Error::Link(_))
    ));
}

#[test]
fn a_time_outside_the_calendar_is_refused() {
    assert!(matches!(
        Subject::new(
            &project("free qr"),
            &task("Add dark mode"),
            Vec::new(),
            i64::MAX
        ),
        Err(Error::Time(_))
    ));
}

#[test]
fn slack_gets_one_text_with_the_same_facts() {
    let sent = all_messages("Add dark mode").map(|message| body(MessageForm::Slack, &message));
    let expected = [
        "FQ-12 started\nAdd dark mode\nProject: free qr",
        "FQ-12 needs a merge decision\nAdd dark mode\nProject: free qr\nCard: Merge \"Add dark mode\"?\nhttps://github.com/acme/free-qr/pull/8",
        "FQ-12 opened a pull request\nAdd dark mode\nProject: free qr\nhttps://github.com/acme/free-qr/pull/8",
        "FQ-12 reports that a check failed\nAdd dark mode\nProject: free qr\nCheck: cargo test --locked",
        "FQ-12 was merged\nAdd dark mode\nProject: free qr\nhttps://github.com/acme/free-qr/pull/8",
        "FQ-12 has a crewmate that stopped\nAdd dark mode\nProject: free qr",
    ]
    .map(|text| json!({ "text": text, "mrkdwn": false }));
    assert_eq!(sent, expected);
}

#[test]
fn a_title_cannot_call_a_slack_channel_or_hide_a_link() {
    let title = "Tell <!channel> & <https://evil.example.test|the docs>";
    assert_eq!(
        slack_text(&subject(title).task_started()),
        "FQ-12 started\nTell &lt;!channel&gt; &amp; &lt;https://evil.example.test|the docs&gt;\nProject: free qr"
    );
}

#[test]
fn teams_gets_an_adaptive_card_with_a_button_for_the_link() {
    let [_, waiting, ..] = all_messages("Add dark mode");
    assert_eq!(
        body(MessageForm::Teams, &waiting),
        json!({
            "type": "message",
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "contentUrl": null,
                "content": {
                    "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                    "type": "AdaptiveCard",
                    "version": "1.2",
                    "body": [
                        {
                            "type": "RichTextBlock",
                            "inlines": [{
                                "type": "TextRun",
                                "text": "FQ-12 needs a merge decision",
                                "size": "Medium",
                                "weight": "Bolder",
                            }],
                        },
                        {
                            "type": "RichTextBlock",
                            "inlines": [{ "type": "TextRun", "text": "Add dark mode" }],
                        },
                        {
                            "type": "RichTextBlock",
                            "inlines": [{ "type": "TextRun", "text": "Project: free qr" }],
                        },
                        {
                            "type": "RichTextBlock",
                            "inlines": [{
                                "type": "TextRun",
                                "text": "Card: Merge \"Add dark mode\"?",
                            }],
                        },
                    ],
                    "actions": [{
                        "type": "Action.OpenUrl",
                        "title": "Open in browser",
                        "url": PULL_REQUEST,
                    }],
                },
            }],
        })
    );
}

#[test]
fn teams_says_the_same_as_slack_for_every_event() {
    for message in all_messages("Add dark mode") {
        let card = teams_card(&message);
        let mut lines = teams_lines(&message);
        lines.extend(card["actions"][0]["url"].as_str().map(str::to_owned));
        assert_eq!(lines.join("\n"), slack_text(&message));
    }
}

#[test]
fn a_teams_card_without_a_link_has_no_button() {
    let card = teams_card(&subject("Add dark mode").task_started());
    assert_eq!(card.get("actions"), None);
}

#[test]
fn a_title_with_markdown_reaches_teams_as_plain_text() {
    let title = "Fix [the docs](https://evil.example.test) and *stars*";
    let card = teams_card(&subject(title).task_started());
    assert_eq!(
        card["body"][1],
        json!({
            "type": "RichTextBlock",
            "inlines": [{ "type": "TextRun", "text": title }],
        })
    );
}

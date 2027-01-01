#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_store::{
    AssistantAction, Error, NewTicketWrite, Store, TaskTicket, TicketCard, TicketPlace,
    TicketStart, TicketWrite,
};
use crewdeck_types::{
    Card, CardShape, DecisionOption, InboxMessageId, KEEP_FROM_TICKET_OPTION, Project,
    SEND_TO_TICKET_OPTION, TaskEventKind, TaskId, TaskState, TicketSettings, TicketWriteId,
    TicketWriteKind, TicketWriteResult,
};
use tempfile::TempDir;

const OWN: u64 = 4312;

struct Fixture {
    _dir: TempDir,
    store: Store,
    project: Project,
    message: InboxMessageId,
    task: TaskId,
}

fn place() -> TicketPlace {
    TicketPlace {
        organization: "dev.azure.com/example".to_owned(),
        azure_project: "My Shop".to_owned(),
    }
}

fn ticket(ticket: u64) -> TaskTicket {
    TaskTicket {
        place: place(),
        ticket,
    }
}

fn card() -> TicketCard {
    TicketCard {
        title: "Send it?".to_owned(),
        body_html: "<p>text</p>".to_owned(),
        shape: CardShape::Decision {
            options: [SEND_TO_TICKET_OPTION, KEEP_FROM_TICKET_OPTION]
                .map(|id| DecisionOption {
                    id: id.to_owned(),
                    label: id.to_owned(),
                    recommended: false,
                })
                .to_vec(),
            answer: None,
            expired_at_ms: None,
        },
    }
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
        let writer = store.writer();
        let project = writer.create_project("shop", "/repos/shop").await.unwrap();
        let message = writer
            .post_user_message(project.id, "Fix #4312, it is like 4200")
            .await
            .unwrap()
            .id;
        let (task, _) = writer
            .create_task_from_message(project.id, "Fix totals", "", message, None)
            .await
            .unwrap();
        let fixture = Self {
            _dir: dir,
            store,
            project,
            message,
            task: task.id,
        };
        fixture.comments_by_themselves(true).await;
        fixture
    }

    async fn linked() -> Self {
        let fixture = Self::new().await;
        fixture.link(OWN).await.unwrap();
        fixture
    }

    async fn comments_by_themselves(&self, on: bool) {
        let settings = TicketSettings {
            project_id: self.project.id,
            organization: place().organization,
            azure_project: place().azure_project,
            send_comments: on,
        };
        self.store
            .writer()
            .set_ticket_settings(settings)
            .await
            .unwrap();
    }

    async fn link(&self, number: u64) -> Result<(), Error> {
        self.store
            .writer()
            .link_ticket(self.task, None, ticket(number), None)
            .await
    }

    fn new_write(&self, kind: TicketWriteKind, ticket: Option<u64>) -> NewTicketWrite {
        NewTicketWrite {
            id: TicketWriteId::new(),
            task_id: self.task,
            place: place(),
            kind,
            ticket,
            content: "Fixed in PR 2101".to_owned(),
        }
    }

    async fn comment(&self, ticket: u64) -> Result<TicketWrite, Error> {
        let new = self.new_write(TicketWriteKind::Comment, Some(ticket));
        self.store.writer().save_own_ticket_comment(new, None).await
    }

    async fn comment_for(&self, message_id: InboxMessageId) -> TicketWrite {
        let new = self.new_write(TicketWriteKind::Comment, Some(OWN));
        let action = AssistantAction {
            message_id,
            task_id: self.task,
            action: serde_json::json!({ "type": "commentedOnTicket" }),
            confirmed: true,
        };
        let writer = self.store.writer();
        writer
            .save_own_ticket_comment(new, Some(action))
            .await
            .unwrap()
    }

    async fn later_message(&self) -> InboxMessageId {
        let writer = self.store.writer();
        let later = writer.post_user_message(self.project.id, "again").await;
        later.unwrap().id
    }

    async fn end(&self, id: TicketWriteId, result: TicketWriteResult) {
        self.start(id).await;
        let writer = self.store.writer();
        writer
            .end_ticket_write(id, None, result, "note".to_owned())
            .await
            .unwrap();
    }

    async fn on_card(&self, kind: TicketWriteKind, ticket: Option<u64>) -> Card {
        self.store
            .writer()
            .post_ticket_card(self.new_write(kind, ticket), card(), None)
            .await
            .unwrap()
    }

    async fn start(&self, id: TicketWriteId) -> TicketStart {
        self.store
            .writer()
            .start_ticket_write(id, None)
            .await
            .unwrap()
    }

    fn of_card(&self, card: &Card) -> TicketWrite {
        self.store
            .reader()
            .unwrap()
            .ticket_write_on_card(card.id)
            .unwrap()
            .unwrap()
    }

    fn events(&self) -> Vec<TaskEventKind> {
        let events = self.store.reader().unwrap().events(self.task).unwrap();
        events.into_iter().map(|event| event.kind).collect()
    }
}

#[tokio::test]
async fn a_task_gets_only_a_ticket_that_the_user_named() {
    let fixture = Fixture::new().await;
    for refused in [99, 431] {
        let error = fixture.link(refused).await.unwrap_err().to_string();
        assert!(error.contains("the user did not name ticket"), "{error}");
    }
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.task_ticket(fixture.task).unwrap(), None);

    fixture.link(OWN).await.unwrap();
    fixture.link(OWN).await.unwrap();
    assert_eq!(reader.task_ticket(fixture.task).unwrap(), Some(ticket(OWN)));
    fixture.link(4200).await.unwrap();
    assert_eq!(
        reader.task_ticket(fixture.task).unwrap(),
        Some(ticket(4200))
    );
    let linked = fixture
        .events()
        .into_iter()
        .filter_map(|kind| match kind {
            TaskEventKind::TicketLinked { ticket } => Some(ticket),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(linked, [OWN, 4200]);
}

#[tokio::test]
async fn a_later_message_of_the_user_can_name_the_ticket_but_the_words_of_the_assistant_cannot() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let later = writer
        .post_user_message(fixture.project.id, "I meant 777")
        .await
        .unwrap();
    writer
        .link_ticket(fixture.task, Some(later.id), ticket(777), None)
        .await
        .unwrap();

    let (other, _) = writer
        .create_task_from_message(fixture.project.id, "Other", "888", fixture.message, None)
        .await
        .unwrap();
    writer
        .link_ticket(other.id, Some(fixture.message), ticket(888), None)
        .await
        .unwrap_err();
}

#[tokio::test]
async fn a_comment_goes_by_itself_only_to_the_own_ticket_and_only_when_switched_on() {
    let fixture = Fixture::new().await;
    fixture.comment(OWN).await.unwrap_err();
    fixture.link(OWN).await.unwrap();
    fixture.comment(4200).await.unwrap_err();
    fixture.comments_by_themselves(false).await;
    fixture.comment(OWN).await.unwrap_err();
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.unsettled_ticket_writes().unwrap(), []);

    fixture.comments_by_themselves(true).await;
    let saved = fixture.comment(OWN).await.unwrap();
    assert_eq!(saved.tried_at_ms, None);
    assert_eq!(
        reader.unsettled_ticket_writes().unwrap(),
        std::slice::from_ref(&saved)
    );
    let TicketStart::Send(started) = fixture.start(saved.id).await else {
        panic!("the comment was not started");
    };
    assert!(started.tried_at_ms.is_some());
}

#[tokio::test]
async fn the_own_ticket_is_checked_again_right_before_a_comment_is_sent() {
    for change in ["ticket", "switch", "project"] {
        let fixture = Fixture::linked().await;
        let saved = fixture.comment(OWN).await.unwrap();
        match change {
            "ticket" => fixture.link(4200).await.unwrap(),
            "switch" => fixture.comments_by_themselves(false).await,
            _ => {
                let writer = fixture.store.writer();
                writer
                    .remove_ticket_settings(fixture.project.id)
                    .await
                    .unwrap();
            }
        }
        let TicketStart::Ended(ended) = fixture.start(saved.id).await else {
            panic!("{change}: the comment was started");
        };
        assert_eq!(ended.result, Some(TicketWriteResult::Refused), "{change}");
        assert_eq!(ended.tried_at_ms, None, "{change}");
    }
}

#[tokio::test]
async fn the_same_comment_is_saved_once_for_a_message_and_again_for_a_later_one() {
    for result in TicketWriteResult::ALL {
        let fixture = Fixture::linked().await;
        let first = fixture.comment_for(fixture.message).await;
        assert_eq!(fixture.comment_for(fixture.message).await, first);
        fixture.end(first.id, result).await;
        assert_eq!(fixture.comment_for(fixture.message).await.id, first.id);

        let later = fixture.later_message().await;
        let second = fixture.comment_for(later).await;
        assert_ne!(second.id, first.id, "{result}");
        assert_eq!(second.result, None);
    }
}

#[tokio::test]
async fn an_open_comment_also_answers_a_later_message_that_asks_for_it() {
    let fixture = Fixture::linked().await;
    let first = fixture.comment_for(fixture.message).await;
    fixture.start(first.id).await;
    let later = fixture.later_message().await;
    assert_eq!(fixture.comment_for(later).await.id, first.id);
    fixture.end(first.id, TicketWriteResult::Sent).await;
    assert_eq!(fixture.comment_for(later).await.id, first.id);

    let reader = fixture.store.reader().unwrap();
    let actions = reader.assistant_actions(later).unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].action["write"], first.id.to_string());
}

#[tokio::test]
async fn a_write_is_started_once_and_ended_once() {
    let fixture = Fixture::linked().await;
    let writer = fixture.store.writer();
    let saved = fixture.comment(OWN).await.unwrap();
    assert!(matches!(
        fixture.start(saved.id).await,
        TicketStart::Send(_)
    ));
    assert!(matches!(
        fixture.start(saved.id).await,
        TicketStart::AlreadyTried(_)
    ));
    for result in [TicketWriteResult::Sent, TicketWriteResult::Failed] {
        let ended = writer
            .end_ticket_write(saved.id, None, result, "done".to_owned())
            .await
            .unwrap();
        assert_eq!(ended.result, Some(TicketWriteResult::Sent));
    }
    assert!(matches!(
        fixture.start(saved.id).await,
        TicketStart::Ended(_)
    ));
    let ends = fixture
        .events()
        .into_iter()
        .filter(|kind| matches!(kind, TaskEventKind::TicketWriteEnded { .. }))
        .collect::<Vec<_>>();
    assert_eq!(
        ends,
        [TaskEventKind::TicketWriteEnded {
            write: TicketWriteKind::Comment,
            ticket: Some(OWN),
            result: TicketWriteResult::Sent,
            note: "done".to_owned(),
        }]
    );
}

#[tokio::test]
async fn a_write_on_a_card_starts_only_after_a_yes() {
    let fixture = Fixture::linked().await;
    let writer = fixture.store.writer();
    let shown = fixture.on_card(TicketWriteKind::State, Some(OWN)).await;
    let again = fixture.on_card(TicketWriteKind::State, Some(OWN)).await;
    assert_eq!(again.id, shown.id);
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.unsettled_ticket_writes().unwrap(), []);
    let task = reader.task(fixture.task).unwrap().unwrap();
    assert_eq!(task.state, TaskState::Waiting);

    writer
        .answer_decision(shown.id, SEND_TO_TICKET_OPTION, None)
        .await
        .unwrap();
    let write = fixture.of_card(&shown);
    let started = writer
        .start_ticket_write(write.id, Some("chosen".to_owned()))
        .await
        .unwrap();
    let TicketStart::Send(started) = started else {
        panic!("the answered write was not started");
    };
    assert_eq!(started.content, "chosen");
}

#[tokio::test]
async fn agents_get_a_ticket_card_without_its_text_and_other_cards_whole() {
    let fixture = Fixture::linked().await;
    let about_ticket = fixture.on_card(TicketWriteKind::State, Some(OWN)).await;
    let writer = fixture.store.writer();
    let other = writer
        .emit_card(fixture.task, "Note", "<p>other</p>", CardShape::Note)
        .await
        .unwrap();
    let reader = fixture.store.reader().unwrap();
    let shown = reader.card(about_ticket.id).unwrap().unwrap();
    assert_eq!(shown.body_html, "<p>text</p>");

    let replaced = Card {
        body_html: "This card is about an Azure DevOps ticket; use read_ticket to read the ticket."
            .to_owned(),
        ..shown
    };
    let cards = reader.cards_for_agents(fixture.task).unwrap();
    assert_eq!(cards.len(), 2);
    for card in [replaced, other] {
        assert!(cards.contains(&card), "{cards:?}");
        assert_eq!(reader.card_for_agents(card.id).unwrap(), Some(card));
    }
}

#[tokio::test]
async fn a_write_without_a_yes_ends_as_refused_and_is_never_tried() {
    let fixture = Fixture::linked().await;
    let writer = fixture.store.writer();
    for answer in [Some(KEEP_FROM_TICKET_OPTION), None] {
        let shown = fixture.on_card(TicketWriteKind::Create, None).await;
        if let Some(answer) = answer {
            writer
                .answer_decision(shown.id, answer, None)
                .await
                .unwrap();
        }
        let TicketStart::Ended(ended) = fixture.start(fixture.of_card(&shown).id).await else {
            panic!("a write without a yes was started");
        };
        assert_eq!(ended.result, Some(TicketWriteResult::Refused));
        assert_eq!(ended.tried_at_ms, None);
    }
}

#[tokio::test]
async fn a_new_work_item_gets_its_number_when_it_is_sent() {
    let fixture = Fixture::linked().await;
    let writer = fixture.store.writer();
    let shown = fixture.on_card(TicketWriteKind::Create, None).await;
    writer
        .answer_decision(shown.id, SEND_TO_TICKET_OPTION, None)
        .await
        .unwrap();
    let write = fixture.of_card(&shown);
    fixture.start(write.id).await;
    let ended = writer
        .end_ticket_write(
            write.id,
            Some(4400),
            TicketWriteResult::Sent,
            "Totals".to_owned(),
        )
        .await
        .unwrap();
    assert_eq!(ended.ticket, Some(4400));
}

#[tokio::test]
async fn settings_are_changed_listed_and_forgotten_with_the_project() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    fixture.comments_by_themselves(false).await;
    let listed = reader.ticket_settings().unwrap();
    assert_eq!(listed.len(), 1);
    assert!(!listed[0].send_comments);
    assert_eq!(
        reader.project_ticket_settings(fixture.project.id).unwrap(),
        listed.first().cloned()
    );
    writer
        .transition_task(fixture.task, TaskState::Cancelled, None)
        .await
        .unwrap();
    writer.remove_project(fixture.project.id).await.unwrap();
    assert_eq!(
        reader.project_ticket_settings(fixture.project.id).unwrap(),
        None
    );
}

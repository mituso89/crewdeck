#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_types::{
    AddDirection, AddProject, AnswerCard, AppSwitch, CommandError, ComputerId, CoreAnswer,
    CoreCommand, OtherComputer, SetAppSwitch, Snapshot, SubmitText,
};

use super::*;
use crate::support::init_repo;

fn a_task_with_a_card() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Pick a color","brief":"pick one"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"post_card","arguments":{
                "taskId":"{{created.task.id}}",
                "title":"Which color?",
                "bodyHtml":"<p>which one</p>",
                "shape":{"kind":"decision","options":[
                    {"id":"red","label":"Red"},
                    {"id":"blue","label":"Blue"}
                ]}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

struct Window {
    side: FarSide,
    core: CoreRun,
    computers: Computers,
    id: ComputerId,
}

impl Window {
    async fn open() -> Self {
        let side = FarSide::start();
        let turns = json!([a_task_with_a_card(), immediate_turn(), immediate_turn()]);
        let core = side.start_crewdeck_with(&turns);
        side.let_computers_in("on");
        init_repo(&side.path("harbor"));
        let computers = side.computers();
        add(&computers, "box").await;
        let id = computers.list()[0].id;
        seen(&computers, |_| true).await;
        Self {
            side,
            core,
            computers,
            id,
        }
    }

    async fn ask(&self, command: CoreCommand) -> Result<CoreAnswer, CommandError> {
        self.computers.request(self.id, command).await
    }

    async fn ask_for_a_card(&self) -> Snapshot {
        let path = self.side.path("harbor").display().to_string();
        self.ask(CoreCommand::AddProject(AddProject { path }))
            .await
            .unwrap();
        let there = seen(&self.computers, |view| !view.projects.is_empty()).await;
        let message = SubmitText {
            project_id: there.snapshot.projects[0].id,
            text: "pick a color".to_owned(),
            attachments: Vec::new(),
        };
        self.ask(CoreCommand::SubmitText(message)).await.unwrap();
        seen(&self.computers, |view| !view.open_cards.is_empty())
            .await
            .snapshot
    }
}

async fn when(computers: &Computers, what: impl Fn(&OtherComputer) -> bool) -> OtherComputer {
    let mut changes = computers.subscribe_views();
    let found = async {
        loop {
            if let Some(other) = computers.others().into_iter().find(&what) {
                return other;
            }
            changes.changed().await.unwrap();
        }
    };
    tokio::time::timeout(WAIT, found).await.unwrap()
}

pub(super) async fn seen(computers: &Computers, what: impl Fn(&Snapshot) -> bool) -> OtherComputer {
    when(computers, |other| other.reachable && what(&other.snapshot)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_cards_conversation_record_and_settings_of_another_computer_work_from_here() {
    let window = Window::open().await;
    let snapshot = window.ask_for_a_card().await;
    let card = &snapshot.open_cards[0];
    assert_eq!(card.title, "Which color?");
    assert_eq!(window.computers.others()[0].name, "box");
    assert_eq!(snapshot.tasks[0].title, "Pick a color");

    let conversations = window.computers.conversations();
    assert_eq!(conversations[0].computer_id, window.id);
    assert_eq!(
        conversations[0].conversation.messages[0].text,
        "pick a color"
    );

    let record = window
        .ask(CoreCommand::TaskRecord {
            task_id: card.task_id,
        })
        .await;
    let Ok(CoreAnswer::TaskRecord(record)) = record else {
        panic!("no record: {:?}", record.err());
    };
    assert_eq!(record.task.brief, "pick one");

    let answer = AnswerCard {
        card_id: card.id,
        option_id: Some("blue".to_owned()),
        note: None,
    };
    window
        .ask(CoreCommand::AnswerCard(answer.clone()))
        .await
        .unwrap();
    let answered = seen(&window.computers, |view| view.open_cards.is_empty()).await;
    assert_eq!(answered.snapshot.tasks.len(), 1);
    let again = window.ask(CoreCommand::AnswerCard(answer)).await;
    assert!(again.is_err());

    let on = SetAppSwitch {
        switch: AppSwitch::StayAwake,
        on: false,
    };
    window.ask(CoreCommand::SetAppSwitch(on)).await.unwrap();
    let settings = window.ask(CoreCommand::Settings).await;
    let Ok(CoreAnswer::Settings(settings)) = settings else {
        panic!("no settings: {:?}", settings.err());
    };
    assert!(!settings.stay_awake);
    assert_eq!(settings.projects[0].name, "harbor");
    let direction = AddDirection {
        project_id: None,
        text: "Use plain words".to_owned(),
    };
    window
        .ask(CoreCommand::AddDirection(direction))
        .await
        .unwrap();
    let directions = window.ask(CoreCommand::Directions).await.unwrap();
    assert!(
        matches!(&directions, CoreAnswer::Directions(list) if list[0].text == "Use plain words")
    );
    window.computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_computer_last_showed_stays_after_a_restart_until_the_computer_is_removed() {
    let Window {
        side,
        core,
        computers,
        id,
    } = {
        let window = Window::open().await;
        window.ask_for_a_card().await;
        window
    };
    drop(core);
    let connect = side.pids().remove(0);
    Command::new("kill").arg(&connect).status().unwrap();
    let away = when(&computers, |other| !other.reachable).await;
    assert_eq!(away.snapshot.open_cards[0].title, "Which color?");
    let refused = computers.request(id, CoreCommand::Settings).await;
    assert!(
        refused
            .err()
            .unwrap()
            .message
            .contains("box is out of reach, so this cannot be done there now")
    );
    computers.stop().await;

    let computers = side.computers();
    computers.start().await.unwrap();
    let kept = computers.others().remove(0);
    assert!(!kept.reachable);
    assert_eq!(kept.seen_at_ms, away.seen_at_ms);
    assert_eq!(kept.snapshot, away.snapshot);
    assert_eq!(
        computers.conversations()[0].conversation.messages[0].text,
        "pick a color"
    );

    computers.remove(id).await.unwrap();
    assert!(computers.others().is_empty());
    let computers = side.computers();
    computers.start().await.unwrap();
    assert!(computers.others().is_empty());
    let database = rusqlite::Connection::open(side.path("here/crewdeck.db")).unwrap();
    let left: i64 = database
        .query_row("SELECT count(*) FROM computers", [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_there_is_shown_here_at_once() {
    let window = Window::open().await;
    let started = Instant::now();
    window.side.let_computers_in("on");
    let repo = window.side.path("harbor");
    let output = run_cli(
        &window.side.data_dir(),
        &["say", "--project", &repo.to_string_lossy(), "pick a color"],
    );
    assert!(output.status.success(), "{output:?}");
    seen(&window.computers, |view| !view.open_cards.is_empty()).await;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(15), "{took:?}");
    window.computers.stop().await;
}

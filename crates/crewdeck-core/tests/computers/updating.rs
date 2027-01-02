use std::fs;

use crewdeck_types::{
    AddedComputer, ComputerConnection, UpdateComputer, UpdateThere, UpdatedComputer,
};
use tokio::task::JoinSet;

use super::{OtherSide, a_side_with_a_view};

const OLDER: &str = r#"{"crewdeckLink":1,"version":"0.6.9"}"#;
const CLI: &str = r#"{"package":"linuxX64","needsAdmin":true,"runsAsService":true}"#;

const DOWNLOADING: &str = r#"{"kind":"downloading","version":"0.9.0","percent":40}"#;

fn refused(reason: &str) -> String {
    format!(r#"{{"kind":"refused","reason":"{reason}","message":""}}"#)
}

fn app(step: &str) -> String {
    format!(
        r#"{{"kind":"update","app":{{"version":"0.6.9","block":null,"step":{step}}},"cli":{CLI}}}"#
    )
}

fn blocked_app(block: &str) -> String {
    format!(
        r#"{{"kind":"update","app":{{"version":"0.6.9","block":"{block}","step":{{"kind":"idle"}}}},"cli":{CLI}}}"#
    )
}

fn only_cli(cli: &str) -> String {
    format!(r#"{{"kind":"update","app":null,"cli":{cli}}}"#)
}

fn side_that_answers(hello: &str, answers: &[String]) -> OtherSide {
    let side = OtherSide::new();
    side.now_answers(hello, answers);
    side
}

impl OtherSide {
    fn now_answers(&self, hello: &str, answers: &[String]) {
        self.set_cli(&format!(
            r#"echo '{hello}'
n=0
while read -r line; do
  echo "$line" >> "$HOME/asked"
  n=$((n + 1))
  result=$(sed -n "${{n}}p" "$HOME/answers")
  [ -n "$result" ] || exit 0
  id=${{line#*:}}; id=${{id%%,*}}
  echo '{{"id":'$id',"result":'"$result"'}}'
done"#
        ));
        fs::write(self.dir.path().join("home/answers"), answers.join("\n")).unwrap();
    }

    fn asked(&self) -> String {
        fs::read_to_string(self.dir.path().join("home/asked")).unwrap_or_default()
    }

    async fn update(&self) -> UpdatedComputer {
        let input = UpdateComputer {
            address: "mac-mini".to_owned(),
        };
        self.computers.update_there(&input).await.unwrap()
    }

    async fn not_updated(&self) -> (String, Option<UpdateThere>) {
        match self.update().await {
            UpdatedComputer::NotUpdated { problem } => (problem.message, problem.update),
            other => panic!("{other:?}"),
        }
    }
}

fn command(update: Option<UpdateThere>) -> (String, bool) {
    match update {
        Some(UpdateThere::Command {
            command,
            start_again,
        }) => (command, start_again),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn an_older_desktop_app_there_can_be_updated_from_here() {
    for step in ["idle", "upToDate"] {
        let side = side_that_answers(OLDER, &[app(&format!(r#"{{"kind":"{step}"}}"#))]);
        let problem = side.problem().await;
        assert!(
            problem.message.contains("crewdeck 0.6.9 on mac-mini")
                && problem.message.ends_with("Update crewdeck on mac-mini."),
            "{problem:?}"
        );
        assert_eq!(problem.update, Some(UpdateThere::Button));
        assert_eq!(
            side.asked(),
            "{\"id\":1,\"ask\":{\"kind\":\"update\",\"start\":false}}\n"
        );
        assert!(side.computers.list().is_empty());
    }
}

#[tokio::test]
async fn an_older_cli_there_shows_the_command_to_run() {
    let side = side_that_answers(OLDER, &[only_cli(CLI)]);
    let (text, start_again) = command(side.problem().await.update);
    assert!(text.contains("_linux_x64.tar.gz"), "{text}");
    assert!(text.ends_with("crewdeck-cli service on"), "{text}");
    assert!(!start_again);

    let by_hand = CLI.replace("\"runsAsService\":true", "\"runsAsService\":false");
    let side = side_that_answers(OLDER, &[only_cli(&by_hand)]);
    let (text, start_again) = command(side.problem().await.update);
    assert!(!text.contains("service"), "{text}");
    assert!(start_again);
}

#[tokio::test]
async fn an_app_that_cannot_update_itself_gets_a_command_or_words() {
    let side = side_that_answers(OLDER, &[blocked_app("debianPackage")]);
    let (text, start_again) = command(side.problem().await.update);
    assert!(text.contains("sudo apt install ./crewdeck_"), "{text}");
    assert!(start_again);

    for block in ["unpackedAppImage", "notInstalled"] {
        let side = side_that_answers(OLDER, &[blocked_app(block)]);
        let problem = side.problem().await;
        assert_eq!(problem.update, None, "{block}");
        assert!(
            problem
                .message
                .contains("from github.com/mituso89/crewdeck/releases"),
            "{problem:?}"
        );
    }
}

#[tokio::test]
async fn a_newer_crewdeck_there_is_asked_nothing_and_this_computer_is_the_one_to_update() {
    let side = side_that_answers(r#"{"crewdeckLink":99,"version":"9.9.9"}"#, &[]);
    let problem = side.problem().await;
    assert!(
        problem
            .message
            .ends_with("Update crewdeck on this computer, under Settings > General."),
        "{problem:?}"
    );
    assert_eq!(problem.update, None);
    let (message, update) = side.not_updated().await;
    assert_eq!((message, update), (problem.message, None));
    assert_eq!(side.asked(), "");
}

#[tokio::test]
async fn a_crewdeck_there_that_does_not_answer_still_names_the_computer_to_update() {
    let side = side_that_answers(OLDER, &[]);
    let problem = side.problem().await;
    assert!(
        problem.message.ends_with(
            "Update crewdeck on mac-mini. If it is updated already, start it again there."
        ),
        "{problem:?}"
    );

    for (reason, says) in [
        ("notRunning", "crewdeck is not running on mac-mini"),
        ("turnedOff", "does not let other computers in"),
    ] {
        let side = side_that_answers(OLDER, &[refused(reason)]);
        let problem = side.problem().await;
        assert!(
            problem.message.contains("Update crewdeck on mac-mini.")
                && problem.message.contains(says),
            "{problem:?}"
        );
        assert_eq!(problem.update, None);
        let (message, _) = side.not_updated().await;
        assert!(message.contains(says), "{message}");
    }
}

#[tokio::test]
async fn a_press_starts_the_update_once_and_follows_it_until_the_app_closes() {
    let side = side_that_answers(
        OLDER,
        &[
            app(r#"{"kind":"checking"}"#),
            app(DOWNLOADING),
            refused("notRunning"),
        ],
    );
    let restarts = UpdatedComputer::Restarts {
        version: "0.9.0".to_owned(),
    };
    assert_eq!(side.update().await, restarts);
    let asked = side.asked();
    assert_eq!(asked.matches(r#""start":true"#).count(), 1, "{asked}");
    assert_eq!(asked.matches(r#""start":false"#).count(), 2, "{asked}");

    let installing = app(r#"{"kind":"installing","version":"0.9.0"}"#);
    for answers in [
        vec![app(DOWNLOADING), refused("cannotAnswerOthers")],
        vec![app(DOWNLOADING), refused("failed")],
        vec![installing.clone(), app(r#"{"kind":"idle"}"#)],
        vec![installing],
    ] {
        let side = side_that_answers(OLDER, &answers);
        assert_eq!(side.update().await, restarts, "{answers:?}");
    }
}

#[tokio::test]
async fn a_connection_lost_before_the_install_is_not_called_a_restart() {
    for step in [DOWNLOADING, r#"{"kind":"checking"}"#] {
        let side = side_that_answers(OLDER, &[app(step)]);
        assert_eq!(
            side.not_updated().await,
            (
                "The connection to mac-mini was lost. The update may still go on there.".to_owned(),
                Some(UpdateThere::Button)
            ),
            "{step}"
        );
    }
}

#[tokio::test]
async fn a_press_that_did_not_get_through_keeps_the_button_only_when_a_new_one_can_help() {
    for (cli, says, button) in [
        (
            "echo 'Connection timed out' >&2; exit 255",
            "cannot be reached",
            true,
        ),
        (
            "echo 'Permission denied (publickey).' >&2; exit 255",
            "refused the sign-in",
            false,
        ),
        (
            "echo 'Host key verification failed.' >&2; exit 255",
            "does not know the host key",
            false,
        ),
        ("exit 2", "is too old to answer", false),
        ("exit 127", "could not be started there", false),
    ] {
        let (message, update) = OtherSide::with_cli(cli).not_updated().await;
        assert!(message.contains(says), "{message}");
        assert_eq!(update, button.then_some(UpdateThere::Button), "{message}");
    }

    for (answers, button) in [
        (vec![], true),
        (vec![refused("failed")], true),
        (vec![refused("notRunning")], false),
        (vec![refused("cannotAnswerOthers")], false),
        (vec![refused("turnedOff")], false),
    ] {
        let (message, update) = side_that_answers(OLDER, &answers).not_updated().await;
        assert_eq!(update, button.then_some(UpdateThere::Button), "{message}");
    }
}

#[tokio::test]
async fn a_switch_turned_off_during_the_update_is_a_refusal() {
    for step in [DOWNLOADING, r#"{"kind":"installing","version":"0.9.0"}"#] {
        let side = side_that_answers(OLDER, &[app(step), refused("turnedOff")]);
        let (message, update) = side.not_updated().await;
        assert!(
            message.contains("does not let other computers in"),
            "{message}"
        );
        assert_eq!(update, None);
    }
}

#[tokio::test]
async fn only_an_answer_about_the_versions_counts_as_a_version_problem() {
    let newer = r#"{"crewdeckLink":99,"version":"9.9.9"}"#;
    for (hello, answers, versions_differ) in [
        (OLDER, vec![app(r#"{"kind":"idle"}"#)], true),
        (OLDER, vec![only_cli(CLI)], true),
        (OLDER, vec![blocked_app("notInstalled")], true),
        (newer, vec![], true),
        (OLDER, vec![refused("notRunning")], false),
        (OLDER, vec![], false),
    ] {
        let problem = side_that_answers(hello, &answers).problem().await;
        assert_eq!(problem.versions_differ, versions_differ, "{problem:?}");
    }
}

#[tokio::test]
async fn an_update_that_fails_there_says_why_and_can_be_pressed_again() {
    let failed = r#"{"kind":"failed","message":"There is not enough free disk space."}"#;
    let side = side_that_answers(OLDER, &[app(failed)]);
    let (message, update) = side.not_updated().await;
    assert_eq!(
        message,
        "crewdeck on mac-mini was not updated. There is not enough free disk space."
    );
    assert_eq!(update, Some(UpdateThere::Button));
}

#[tokio::test]
async fn a_cli_older_than_the_app_that_runs_there_is_named_with_its_command() {
    let only_the_cli =
        r#"{"crewdeckLink":3,"version":"0.6.9","running":{"crewdeckLink":5,"version":"0.7.0"}}"#;
    let side = side_that_answers(only_the_cli, &[app(r#"{"kind":"idle"}"#)]);
    let problem = side.problem().await;
    assert!(
        problem
            .message
            .starts_with("crewdeck-cli 0.6.9 on mac-mini")
            && problem
                .message
                .ends_with("Update crewdeck-cli on mac-mini."),
        "{problem:?}"
    );
    let pressed = side.not_updated().await;
    assert_eq!(pressed, (problem.message, problem.update.clone()));
    assert!(!side.asked().contains(r#""start":true"#));
    let (text, start_again) = command(problem.update);
    assert!(text.contains("_linux_x64.tar.gz"), "{text}");
    assert!(!text.contains("service"), "{text}");
    assert!(!start_again);
}

#[derive(Debug, Clone, Copy)]
enum ToUpdate {
    Nothing,
    ThisComputer,
    OtherComputer,
    ItsCli,
}

#[tokio::test]
async fn the_three_versions_decide_together_which_side_to_update() {
    use ToUpdate::{ItsCli, Nothing, OtherComputer, ThisComputer};

    for (cli, running, to_update) in [
        (4, None, OtherComputer),
        (4, Some(4), OtherComputer),
        (4, Some(5), ItsCli),
        (4, Some(6), ThisComputer),
        (5, None, Nothing),
        (5, Some(4), OtherComputer),
        (5, Some(5), Nothing),
        (5, Some(6), ThisComputer),
        (6, None, ThisComputer),
        (6, Some(4), ThisComputer),
        (6, Some(5), ThisComputer),
        (6, Some(6), ThisComputer),
        (6, Some(7), ThisComputer),
        (7, Some(6), ThisComputer),
        (3, Some(4), OtherComputer),
        (4, Some(3), OtherComputer),
    ] {
        let case = format!("cli {cli}, running {running:?}, {to_update:?}");
        let running = running.map_or_else(String::new, |link| {
            format!(r#","running":{{"crewdeckLink":{link},"version":"0.{link}.1"}}"#)
        });
        let hello = format!(r#"{{"crewdeckLink":{cli},"version":"0.{cli}.0"{running}}}"#);
        let side = side_that_answers(&hello, &[app(r#"{"kind":"idle"}"#)]);
        if matches!(to_update, Nothing) {
            assert_eq!(side.update().await, UpdatedComputer::Fits, "{case}");
            assert_eq!(side.asked(), "", "{case}");
            continue;
        }
        let problem = side.problem().await;
        assert!(problem.versions_differ, "{case}");
        let says = match to_update {
            Nothing | ThisComputer => "Update crewdeck on this computer, under Settings > General.",
            OtherComputer => "Update crewdeck on mac-mini.",
            ItsCli => "Update crewdeck-cli on mac-mini.",
        };
        assert!(problem.message.contains(says), "{case}: {problem:?}");
        match to_update {
            Nothing | ThisComputer => {
                assert_eq!(problem.update, None, "{case}");
                assert_eq!(side.not_updated().await, (problem.message, None), "{case}");
                assert_eq!(side.asked(), "", "{case}");
            }
            OtherComputer => assert_eq!(problem.update, Some(UpdateThere::Button), "{case}"),
            ItsCli => {
                command(problem.update);
            }
        }
    }
}

const UPDATE_THERE: &str = "Update crewdeck on mac-mini.";

async fn tries_to_take_over(hello: &'static str, answer: String, what_to_do: Option<&'static str>) {
    let case = format!("{hello} {answer}");
    let side = OtherSide::with_cli(&a_side_with_a_view("exit 1"));
    side.add().await;
    let id = side.computers.list()[0].id;
    side.computers.set_copy(id, true).await.unwrap();
    side.computers.stop().await;
    side.now_answers(hello, &vec![answer; 9]);
    side.computers.start().await.unwrap();
    let away =
        side.until(|connection| matches!(connection, ComputerConnection::NotConnected { .. }));
    let ComputerConnection::NotConnected { problem, .. } = away.await.connection else {
        panic!("{case}");
    };
    assert_eq!(problem.still_runs, what_to_do.is_some(), "{case}");

    side.computers.check_again(id).unwrap();
    let error = side.computers.take_over(id).await.unwrap_err().message;
    if let Some(what_to_do) = what_to_do {
        assert!(
            error.starts_with("crewdeck still runs on mac-mini") && error.contains(what_to_do),
            "{case}: {error}"
        );
        assert_eq!(
            error.contains(UPDATE_THERE),
            hello == OLDER,
            "{case}: {error}"
        );
    } else {
        assert_eq!(
            error, "there is no whole copy of this computer yet",
            "{case}"
        );
    }
    side.computers.stop().await;
}

#[tokio::test]
async fn work_is_taken_over_only_when_the_last_answer_does_not_show_a_running_crewdeck() {
    const SAME: &str = r#"{"crewdeckLink":5,"version":"0.7.0"}"#;
    const NEWER: &str = r#"{"crewdeckLink":99,"version":"9.9.9"}"#;
    let let_in = Some("turn on Let my other computers in");
    let update_here = Some("Update crewdeck on this computer");
    let mut cases = JoinSet::new();
    for (hello, answer, what_to_do) in [
        (OLDER, app(r#"{"kind":"idle"}"#), Some(UPDATE_THERE)),
        (NEWER, refused("failed"), update_here),
        (OLDER, refused("turnedOff"), let_in),
        (SAME, refused("turnedOff"), let_in),
        (SAME, refused("cannotAnswerOthers"), let_in),
        (OLDER, refused("notRunning"), None),
        (SAME, refused("notRunning"), None),
        (SAME, refused("failed"), None),
    ] {
        cases.spawn(tries_to_take_over(hello, answer, what_to_do));
    }
    while let Some(tried) = cases.join_next().await {
        tried.unwrap();
    }
}

#[tokio::test]
async fn an_app_without_a_newer_release_says_where_to_get_one() {
    let side = side_that_answers(OLDER, &[app(r#"{"kind":"upToDate"}"#)]);
    let (message, update) = side.not_updated().await;
    assert!(message.contains("found no newer release"), "{message}");
    assert!(
        message.contains("github.com/mituso89/crewdeck/releases"),
        "{message}"
    );
    assert_eq!(update, None);
}

#[tokio::test]
async fn a_computer_that_fits_by_now_is_left_alone() {
    let side = OtherSide::with_cli(&format!("{}\ncat >> \"$HOME/asked\"", super::HELLO));
    assert_eq!(side.update().await, UpdatedComputer::Fits);
    assert_eq!(side.asked(), "");
    assert!(matches!(side.add().await, AddedComputer::NotAdded { .. }));
}

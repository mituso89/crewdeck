#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

#[path = "computers/updating.rs"]
mod updating;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_core::{Computers, Host, RemoteAccess, SshSetup};
use crewdeck_types::{
    AddComputer, AddedComputer, AnswerCard, CardId, ComputerConnection, ComputerProblem,
    ComputerView, CoreCommand, MessageTo, NotificationProblem, OtherComputer, ProjectId,
    SubmitText, UpdateComputer, UpdatedComputer,
};
use tempfile::TempDir;

#[path = "support/core.rs"]
mod support;

use support::open_core;

struct QuietHost;

impl Host for QuietHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}
}

const HELLO: &str = r#"echo '{"crewdeckLink":6,"version":"0.7.0"}'"#;
const ABOUT: &str = r#"{"kind":"about","about":{"version":"0.7.0","agents":[{"agent":"devin","status":"signedIn"}],"freeDiskBytes":5000,"missing":["gh"]}}"#;

fn script(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct OtherSide {
    dir: TempDir,
    computers: Computers,
}

impl OtherSide {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let ssh = dir.path().join("ssh");
        script(
            &ssh,
            &format!(
                "[ \"$3\" = -G ] && exec sh '{}/resolve'\necho \"$@\" > '{}/args'\nfor last; do :; done\nlast=$(printf '%s' \"$last\" | sed 's#/usr/local/bin#{}/shared-bin#')\nHOME='{}' PATH=/usr/bin:/bin exec sh -c \"$last\"",
                dir.path().display(),
                dir.path().display(),
                dir.path().display(),
                home.display()
            ),
        );
        script(&dir.path().join("resolve"), "echo 'hostname 203.0.113.7'");
        let setup = SshSetup {
            program: ssh,
            user_config: None,
            system_config: None,
            folder: dir.path().join("computers"),
            remote_access: RemoteAccess::only_from(dir.path().join("policy.json")),
        };
        let core = open_core(dir.path(), Arc::new(QuietHost));
        Self {
            computers: Computers::new(&core, setup),
            dir,
        }
    }

    fn with_cli(text: &str) -> Self {
        let side = Self::new();
        side.set_cli(text);
        side
    }

    fn say_at_sign_in(&self, words: &str) {
        let ssh = self.dir.path().join("ssh");
        let text = fs::read_to_string(&ssh).unwrap();
        let said = text.replace("for last;", &format!("{words}for last;"));
        fs::write(ssh, said).unwrap();
    }

    fn set_cli(&self, text: &str) {
        let cli = "home/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli";
        script(&self.dir.path().join(cli), text);
    }

    fn set_policy(&self, text: Option<&str>) {
        let path = self.dir.path().join("policy.json");
        match text {
            Some(text) => fs::write(path, text).unwrap(),
            None => fs::remove_file(path).unwrap(),
        }
    }

    fn set_resolve(&self, text: &str) {
        script(&self.dir.path().join("resolve"), text);
    }

    async fn add(&self) -> AddedComputer {
        let input = AddComputer {
            address: "mac-mini".to_owned(),
        };
        self.computers.add(&input).await.unwrap()
    }

    async fn problem(&self) -> ComputerProblem {
        match self.add().await {
            AddedComputer::NotAdded { problem, .. } => problem,
            AddedComputer::Added { computers } => panic!("added {computers:?}"),
        }
    }

    async fn when(&self, what: impl Fn(&OtherComputer) -> bool) -> OtherComputer {
        let mut changes = self.computers.subscribe_views();
        let seen = async {
            loop {
                if let Some(other) = self.computers.others().into_iter().find(&what) {
                    return other;
                }
                changes.changed().await.unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(20), seen)
            .await
            .unwrap()
    }

    async fn error_of_an_answer(&self) -> String {
        let id = self.computers.list()[0].id;
        let answer = AnswerCard {
            card_id: CardId::new(),
            option_id: None,
            note: None,
        };
        let answered = self.computers.request(id, CoreCommand::AnswerCard(answer));
        answered.await.err().unwrap().message
    }

    fn answers_asked(&self) -> usize {
        let asked = fs::read_to_string(self.dir.path().join("home/asked")).unwrap();
        asked.matches("answerCard").count()
    }

    async fn until(&self, what: impl Fn(&ComputerConnection) -> bool) -> ComputerView {
        let mut changes = self.computers.subscribe();
        let seen = async {
            loop {
                let first = self.computers.list().remove(0);
                if what(&first.connection) {
                    return first;
                }
                changes.changed().await.unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(20), seen)
            .await
            .unwrap()
    }
}

fn answers(result: &str) -> String {
    format!(
        "read -r line; id=${{line#*:}}; id=${{id%%,*}}; echo \"$line\" >> \"$HOME/asked\"; echo '{{\"id\":'$id',\"result\":{result}}}'"
    )
}

fn a_side_with_a_view(card_answer: &str) -> String {
    let done = |kind: &str, value: &str| {
        format!(
            r#"{{"kind":"reply","reply":{{"kind":"done","answer":{{"kind":"{kind}","value":{value}}}}}}}"#
        )
    };
    let snapshot = done(
        "snapshot",
        r#"{"lastSeq":7,"projects":[],"tasks":[],"taskKeys":[],"openCards":[],"activity":[],"exchange":null}"#,
    );
    let conversation = done("conversation", r#"{"messages":[],"cards":[]}"#);
    format!(
        r#"{HELLO}
while read -r line; do
  echo "$line" >> "$HOME/asked"
  id=${{line#*:}}; id=${{id%%,*}}
  case "$line" in
    *'"kind":"copy"'*) result='{{"kind":"copy","answer":{{"kind":"noted"}}}}' ;;
    *'"kind":"about"'*) result='{ABOUT}' ;;
    *'"after":null'*) result='{{"kind":"changed","mark":"one"}}' ;;
    *'"kind":"changed"'*) continue ;;
    *'"kind":"snapshot"'*) result='{snapshot}' ;;
    *'"kind":"conversation"'*) result='{conversation}' ;;
    *) {card_answer} ;;
  esac
  echo '{{"id":'$id',"result":'"$result"'}}'
done"#
    )
}

fn turned_off() -> String {
    let refused = r#"{"kind":"refused","reason":"turnedOff","message":""}"#;
    format!("{HELLO}\n{}\ncat > /dev/null", answers(refused))
}

fn problems() -> [(String, &'static str); 5] {
    let ssh_ends = |says: &str| format!("echo '{says}' >&2; exit 255");
    [
        (turned_off(), "does not let other computers in"),
        (
            ssh_ends("Permission denied (publickey)."),
            "refused the sign-in",
        ),
        (
            ssh_ends("Host key verification failed."),
            "does not know the host key",
        ),
        (
            ssh_ends("REMOTE HOST IDENTIFICATION HAS CHANGED!"),
            "is not the one",
        ),
        (ssh_ends("Connection timed out"), "cannot be reached"),
    ]
}

#[tokio::test]
async fn a_computer_that_is_not_added_still_warns_about_a_public_address() {
    for (cli, says) in problems() {
        let side = OtherSide::with_cli(&cli);
        for (resolved, expected) in [("203.0.113.7", Some("203.0.113.7")), ("192.168.1.20", None)] {
            side.set_resolve(&format!("echo 'hostname {resolved}'"));
            let AddedComputer::NotAdded {
                problem,
                public_host,
            } = side.add().await
            else {
                panic!("added");
            };
            assert!(problem.message.contains(says), "{problem:?}");
            assert_eq!(public_host.as_deref(), expected, "{says}");
        }
    }
}

#[tokio::test]
async fn a_saved_computer_that_does_not_connect_still_warns_about_a_public_address() {
    let side = OtherSide::with_cli(&format!("{HELLO}\n{}\ncat > /dev/null", answers(ABOUT)));
    side.add().await;
    for (cli, says) in problems() {
        side.set_cli(&cli);
        for (resolved, expected) in [("203.0.113.7", Some("203.0.113.7")), ("192.168.1.20", None)] {
            side.computers.stop().await;
            side.set_resolve(&format!("echo 'hostname {resolved}'"));
            side.computers.start().await.unwrap();
            let view = side
                .until(|connection| matches!(connection, ComputerConnection::NotConnected { .. }))
                .await;
            let ComputerConnection::NotConnected {
                problem,
                public_host,
                ..
            } = view.connection
            else {
                panic!("connected");
            };
            assert!(problem.message.contains(says), "{problem:?}");
            assert_eq!(public_host.as_deref(), expected, "{says}");
        }
    }
}

#[tokio::test]
async fn a_policy_stops_every_connection_to_another_computer_before_ssh_starts() {
    let side = OtherSide::with_cli(&format!("{HELLO}\n{}\ncat > /dev/null", answers(ABOUT)));
    side.set_policy(Some(r#"{ "remoteAccess": false }"#));
    let problem = side.problem().await;
    assert!(
        problem.message.starts_with(
            "crewdeck does not connect to mac-mini: remote access is turned off on this computer by "
        ),
        "{problem:?}"
    );
    let input = UpdateComputer {
        address: "mac-mini".to_owned(),
    };
    let updated = side.computers.update_there(&input).await.unwrap();
    assert!(
        matches!(&updated, UpdatedComputer::NotUpdated { problem } if problem.message.contains("turned off")),
        "{updated:?}"
    );
    assert!(!side.dir.path().join("args").exists());
}

#[tokio::test]
async fn an_open_connection_ends_with_the_policy_and_comes_back_without_it() {
    let side = OtherSide::with_cli(&a_side_with_a_view("exit 0"));
    side.add().await;
    side.when(|other| other.reachable).await;
    side.set_policy(Some("broken"));
    let view = side
        .until(|connection| matches!(connection, ComputerConnection::NotConnected { .. }))
        .await;
    let ComputerConnection::NotConnected {
        problem,
        trying_again,
        ..
    } = view.connection
    else {
        panic!("connected");
    };
    assert!(!trying_again);
    assert!(
        problem.still_runs && problem.message.contains("counts as turned off"),
        "{problem:?}"
    );
    side.when(|other| !other.reachable).await;
    side.set_policy(None);
    side.when(|other| other.reachable).await;
    side.computers.stop().await;
}

#[tokio::test]
async fn a_policy_stops_messages_requests_copies_and_a_take_over_with_its_reason() {
    let side = OtherSide::with_cli(&a_side_with_a_view("exit 0"));
    side.add().await;
    side.when(|other| other.reachable).await;
    let id = side.computers.list()[0].id;
    side.set_policy(Some(r#"{ "remoteAccess": false }"#));
    let message = MessageTo {
        computer_id: id,
        message: SubmitText {
            project_id: ProjectId::new(),
            text: "go on".to_owned(),
            attachments: Vec::new(),
        },
    };
    let refused = [
        side.computers
            .request(id, CoreCommand::Snapshot)
            .await
            .err(),
        side.computers.send_message(message).await.err(),
        side.computers.set_copy(id, true).await.err(),
        side.computers.take_over(id).await.err(),
    ];
    for error in refused {
        let message = error.unwrap().message;
        assert!(
            message.starts_with("remote access is turned off on this computer by "),
            "{message}"
        );
    }
    let waiting = side.computers.waiting_messages().await.unwrap();
    assert!(waiting.is_empty(), "{waiting:?}");
    side.computers.set_copy(id, false).await.unwrap();
    side.computers.stop().await;
}

#[tokio::test]
async fn a_look_at_the_address_that_fails_or_hangs_changes_nothing_else() {
    for resolve in ["exit 1", "exec sleep 60"] {
        let side = OtherSide::with_cli(&format!("{HELLO}\n{}\ncat > /dev/null", answers(ABOUT)));
        side.set_resolve(resolve);
        let added = tokio::time::timeout(Duration::from_secs(30), side.add());
        let AddedComputer::Added { computers } = added.await.unwrap() else {
            panic!("not added");
        };
        assert!(
            matches!(
                computers[0].connection,
                ComputerConnection::Connected {
                    public_host: None,
                    ..
                }
            ),
            "{computers:?}"
        );
    }
}

#[tokio::test]
async fn the_cli_inside_the_mac_app_is_found_after_the_words_of_a_login_shell() {
    let side = OtherSide::with_cli(&format!(
        "[ \"$1\" = connect ] || exit 9\necho 'Welcome back'\n{HELLO}\n{}\ncat > /dev/null",
        answers(ABOUT)
    ));
    let AddedComputer::Added { computers } = side.add().await else {
        panic!("not added");
    };
    assert_eq!(computers.len(), 1);
    assert_eq!(computers[0].name, "mac-mini");
    let ComputerConnection::Connected { about, public_host } = &computers[0].connection else {
        panic!("{computers:?}");
    };
    assert_eq!(public_host.as_deref(), Some("203.0.113.7"));
    assert_eq!(about.version, "0.7.0");
    assert_eq!(about.free_disk_bytes, Some(5000));
    let args = fs::read_to_string(side.dir.path().join("args")).unwrap();
    assert!(
        args.starts_with("-F ssh-config -- mac-mini sh -c "),
        "{args}"
    );
    let again = AddComputer {
        address: " mac-mini ".to_owned(),
    };
    let error = side.computers.add(&again).await.unwrap_err();
    assert_eq!(error.message, "mac-mini is already in the list");
}

#[tokio::test]
async fn a_cli_outside_the_path_in_usr_local_bin_is_found() {
    let side = OtherSide::new();
    script(
        &side.dir.path().join("shared-bin/crewdeck-cli"),
        &format!(
            "[ \"$1\" = connect ] || exit 9\n{HELLO}\n{}\ncat > /dev/null",
            answers(ABOUT)
        ),
    );
    assert!(matches!(side.add().await, AddedComputer::Added { .. }));
}

#[tokio::test]
async fn words_of_a_login_shell_without_a_line_break_do_not_hide_the_greeting() {
    for words in ["Welcome back", "{\"motd\":", "\\033[1mWelcome\\033[0m "] {
        let side = OtherSide::with_cli(&format!(
            "printf '{words}'\n{HELLO}\n{}\ncat > /dev/null",
            answers(ABOUT)
        ));
        assert!(
            matches!(side.add().await, AddedComputer::Added { .. }),
            "{words}"
        );
    }
}

#[tokio::test]
async fn a_computer_without_the_cli_is_not_added_and_says_so() {
    for words in ["", "printf 'Welcome back'\n"] {
        let side = OtherSide::new();
        side.say_at_sign_in(words);
        let problem = side.problem().await;
        assert!(
            problem.message.contains("crewdeck-cli was not found there"),
            "{words}: {problem:?}"
        );
        assert!(side.computers.list().is_empty());
    }
}

#[tokio::test]
async fn a_request_from_the_other_side_is_never_carried_out_and_ends_the_connection() {
    let side = OtherSide::with_cli(&format!(
        "{HELLO}\n{}\nsleep 1\necho '{{\"id\":7,\"ask\":{{\"kind\":\"about\"}}}}'\ncat > \"$HOME/replies\"",
        answers(ABOUT)
    ));
    side.add().await;
    let view = side
        .until(|connection| matches!(connection, ComputerConnection::NotConnected { .. }))
        .await;
    let ComputerConnection::NotConnected {
        problem,
        trying_again,
        public_host,
    } = view.connection
    else {
        panic!("still connected");
    };
    assert!(problem.message.contains("did not ask for"), "{problem:?}");
    assert!(trying_again);
    assert_eq!(public_host.as_deref(), Some("203.0.113.7"));
    let replies = fs::read_to_string(side.dir.path().join("home/replies")).unwrap_or_default();
    let answers_it = |line: &str| {
        let sent: serde_json::Value = serde_json::from_str(line).unwrap();
        sent["id"] == 7
    };
    assert!(!replies.lines().any(answers_it), "{replies}");
}

#[tokio::test]
async fn an_answer_to_another_question_ends_the_connection() {
    let side = OtherSide::with_cli(&format!(
        "{HELLO}\nread -r line\necho '{{\"id\":99,\"result\":{ABOUT}}}'\ncat > /dev/null"
    ));
    let problem = side.problem().await;
    assert!(problem.message.contains("did not ask for"), "{problem:?}");
}

#[tokio::test]
async fn a_side_that_never_stops_talking_is_given_up() {
    let side = OtherSide::with_cli("yes '{\"crewdeckLink\":'");
    let problem = side.problem().await;
    assert!(problem.message.contains("did not ask for"), "{problem:?}");
    let side = OtherSide::with_cli("tr '\\0' x < /dev/zero");
    let problem = side.problem().await;
    assert!(problem.message.contains("was lost"), "{problem:?}");
}

#[tokio::test]
async fn a_side_that_lets_no_computer_in_is_not_added() {
    let side = OtherSide::with_cli(&turned_off());
    let problem = side.problem().await;
    assert!(
        problem.message.contains("does not let other computers in"),
        "{problem:?}"
    );
    assert_eq!(problem.command, None);
    assert!(side.computers.list().is_empty());
}

#[tokio::test]
async fn a_computer_can_be_removed_while_another_one_does_not_answer() {
    let side = OtherSide::with_cli(&format!(
        "[ -e \"$HOME/silent\" ] && touch \"$HOME/waiting\" && exec sleep 60\n{HELLO}\n{}\ncat > /dev/null",
        answers(ABOUT)
    ));
    let AddedComputer::Added { computers } = side.add().await else {
        panic!("not added");
    };
    let home = side.dir.path().join("home");
    fs::write(home.join("silent"), "").unwrap();
    let silent = AddComputer {
        address: "silent".to_owned(),
    };
    let removing = async {
        while !home.join("waiting").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        side.computers.remove(computers[0].id).await.unwrap()
    };
    let left = tokio::select! {
        added = side.computers.add(&silent) => panic!("{added:?}"),
        left = tokio::time::timeout(Duration::from_secs(20), removing) => left.unwrap(),
    };
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn an_address_added_twice_at_once_is_kept_once() {
    let side = OtherSide::with_cli(&format!("{HELLO}\n{}\ncat > /dev/null", answers(ABOUT)));
    let input = AddComputer {
        address: "mac-mini".to_owned(),
    };
    let (one, two) = tokio::join!(side.computers.add(&input), side.computers.add(&input));
    let refused = match (one, two) {
        (Ok(AddedComputer::Added { .. }), Err(refused))
        | (Err(refused), Ok(AddedComputer::Added { .. })) => refused,
        other => panic!("{other:?}"),
    };
    assert_eq!(refused.message, "mac-mini is already in the list");
    assert_eq!(side.computers.list().len(), 1);
}

#[tokio::test]
async fn an_answer_that_may_have_arrived_is_not_sent_again_and_says_so() {
    let side = OtherSide::with_cli(&a_side_with_a_view("exit 1"));
    side.add().await;
    let seen = side.when(|other| other.reachable).await;
    assert_eq!(seen.snapshot.last_seq, 7);

    let error = side.error_of_an_answer().await;
    assert!(
        error.contains("does not know whether this was done there"),
        "{error}"
    );
    let away = side.when(|other| !other.reachable).await;
    assert_eq!(away.snapshot, seen.snapshot);
    let error = side.error_of_an_answer().await;
    assert!(error.contains("Nothing was sent"), "{error}");
    side.when(|other| other.reachable).await;
    assert_eq!(side.answers_asked(), 1);
}

#[tokio::test]
async fn a_view_that_cannot_be_read_after_a_reconnect_keeps_the_time_of_the_last_one() {
    let works = a_side_with_a_view("exit 1");
    let side = OtherSide::with_cli(&works);
    side.add().await;
    side.when(|other| other.reachable).await;
    side.computers.stop().await;

    let fails = works.replace(
        r#"*'"kind":"snapshot"'*) result="#,
        r#"*'"kind":"snapshot"'*) touch "$HOME/failed"; exit 1; result="#,
    );
    assert_ne!(fails, works);
    side.set_cli(&fails);
    tokio::time::sleep(Duration::from_millis(50)).await;
    side.computers.start().await.unwrap();
    let saved_at = side.computers.others()[0].seen_at_ms;
    side.until(|connection| matches!(connection, ComputerConnection::NotConnected { .. }))
        .await;
    assert!(side.dir.path().join("home/failed").exists());
    assert_eq!(side.computers.others()[0].seen_at_ms, saved_at);
    side.computers.stop().await;
    side.computers.start().await.unwrap();
    assert_eq!(side.computers.others()[0].seen_at_ms, saved_at);
}

#[tokio::test]
async fn an_answer_that_was_not_done_gives_the_words_of_the_other_side() {
    let not_done = r#"result='{"kind":"notDone","error":{"message":"card is already resolved"}}'"#;
    let side = OtherSide::with_cli(&a_side_with_a_view(not_done));
    side.add().await;
    side.when(|other| other.reachable).await;
    assert_eq!(side.error_of_an_answer().await, "card is already resolved");
    assert!(side.computers.others()[0].reachable);
}

#[tokio::test]
async fn a_crewdeck_that_fails_in_the_middle_of_an_answer_leaves_it_open_whether_it_was_done() {
    let failed = r#"result='{"kind":"refused","reason":"failed","message":"no answer came"}'"#;
    let side = OtherSide::with_cli(&a_side_with_a_view(failed));
    side.add().await;
    side.when(|other| other.reachable).await;
    let error = side.error_of_an_answer().await;
    assert!(
        error.contains("no answer came")
            && error.contains("does not know whether this was done there"),
        "{error}"
    );
}

use crewdeck_types::{
    AboutComputer, CommandError, CoreReply, CoreRequest, MESSAGE_MAX_BYTES, UpdateView,
};
use serde::{Deserialize, Serialize};

pub const LINK_VERSION: u32 = 3;
pub const LINK_HELLO_MAX_BYTES: usize = 64 * 1024;
pub const LINK_REQUEST_MAX_BYTES: usize = 2 * MESSAGE_MAX_BYTES;
pub const LINK_ANSWER_MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkHello {
    pub crewdeck_link: u32,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<u32>,
}

impl LinkHello {
    #[must_use]
    pub fn of_this_crewdeck() -> Self {
        Self {
            crewdeck_link: LINK_VERSION,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            running: None,
        }
    }

    #[must_use]
    pub fn of_the_older(running: Option<Self>) -> Self {
        let own = Self::of_this_crewdeck();
        let Some(running) = running.filter(|running| !running.fits_this_crewdeck()) else {
            return own;
        };
        let link = running.crewdeck_link;
        Self {
            running: Some(link),
            ..if link < LINK_VERSION { running } else { own }
        }
    }

    #[must_use]
    pub fn fits_this_crewdeck(&self) -> bool {
        self.crewdeck_link == LINK_VERSION
    }

    pub(super) fn only_the_cli_is_older(&self) -> bool {
        self.crewdeck_link < LINK_VERSION && self.running == Some(LINK_VERSION)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkRequest {
    pub id: u64,
    pub ask: LinkAsk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LinkAsk {
    About,
    Changed { after: Option<String> },
    Request { request: Box<CoreRequest> },
    Update { start: bool },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkAnswer {
    pub id: u64,
    pub result: LinkResult,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LinkResult {
    About {
        about: AboutComputer,
    },
    Changed {
        mark: String,
    },
    Reply {
        reply: Box<CoreReply>,
    },
    Update {
        app: Option<UpdateView>,
        cli: Option<CliInstall>,
    },
    NotDone {
        error: CommandError,
    },
    Refused {
        reason: LinkRefusal,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliInstall {
    pub package: CliPackage,
    pub needs_admin: bool,
    pub runs_as_service: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CliPackage {
    Debian,
    LinuxX64,
    LinuxArm64,
    MacApp,
    MacAppAtHome,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkRefusal {
    NotRunning,
    CannotAnswerOthers,
    TurnedOff,
    #[serde(other)]
    Failed,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        CliInstall, CliPackage, LINK_VERSION, LinkAnswer, LinkAsk, LinkHello, LinkRequest,
        LinkResult,
    };

    #[test]
    fn the_question_about_an_update_keeps_its_form_in_every_version() {
        for start in [true, false] {
            let form = json!({ "id": 1, "ask": { "kind": "update", "start": start } });
            let ask = LinkAsk::Update { start };
            let request = LinkRequest { id: 1, ask };
            assert_eq!(serde_json::to_value(&request).unwrap(), form);
            assert_eq!(
                serde_json::from_value::<LinkRequest>(form).unwrap(),
                request
            );
        }
        let hello = json!({ "crewdeckLink": 3, "version": "0.7.0" });
        let read: LinkHello = serde_json::from_value(hello.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), hello);
    }

    #[test]
    fn the_answer_about_an_update_keeps_its_form_in_every_version() {
        let app =
            |block: Value, step: Value| json!({ "version": "0.7.0", "block": block, "step": step });
        let step = |kind: &str| json!({ "kind": kind });
        let mut answers = ["idle", "checking", "upToDate"]
            .map(|kind| (app(Value::Null, step(kind)), Value::Null))
            .to_vec();
        answers.extend(
            ["debianPackage", "unpackedAppImage", "notInstalled"]
                .map(|block| (app(json!(block), step("idle")), Value::Null)),
        );
        answers.extend(
            [
                json!({ "kind": "available", "version": "0.8.0" }),
                json!({ "kind": "downloading", "version": "0.8.0", "percent": null }),
                json!({ "kind": "downloading", "version": "0.8.0", "percent": 5 }),
                json!({ "kind": "installing", "version": "0.8.0" }),
                json!({ "kind": "failed", "message": "no" }),
            ]
            .map(|step| (app(Value::Null, step), Value::Null)),
        );
        answers.extend(
            [
                "debian",
                "linuxX64",
                "linuxArm64",
                "macApp",
                "macAppAtHome",
                "other",
            ]
            .map(|package| {
                let cli = json!({ "package": package, "needsAdmin": true, "runsAsService": false });
                (Value::Null, cli)
            }),
        );
        for (app, cli) in answers {
            let form = json!({ "id": 1, "result": { "kind": "update", "app": app, "cli": cli } });
            let answer: LinkAnswer = serde_json::from_value(form.clone()).unwrap();
            assert!(matches!(answer.result, LinkResult::Update { .. }));
            assert_eq!(serde_json::to_value(answer).unwrap(), form);
        }
    }

    #[test]
    fn a_package_that_a_later_version_adds_can_still_be_read() {
        let later =
            json!({ "package": "flatpak", "needsAdmin": false, "runsAsService": true, "more": 1 });
        assert_eq!(
            serde_json::from_value::<CliInstall>(later).unwrap().package,
            CliPackage::Other
        );
    }

    #[test]
    fn the_older_one_of_the_program_and_the_running_crewdeck_counts() {
        let hello = |crewdeck_link| LinkHello {
            crewdeck_link,
            version: "0.1.0".to_owned(),
            running: None,
        };
        let own = LinkHello::of_this_crewdeck();
        assert_eq!(LinkHello::of_the_older(None), own);
        assert_eq!(LinkHello::of_the_older(Some(hello(LINK_VERSION))), own);
        for (running, older) in [
            (LINK_VERSION + 1, own),
            (LINK_VERSION - 1, hello(LINK_VERSION - 1)),
        ] {
            assert_eq!(
                LinkHello::of_the_older(Some(hello(running))),
                LinkHello {
                    running: Some(running),
                    ..older
                }
            );
        }
    }
}

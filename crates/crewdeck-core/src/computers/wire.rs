use crewdeck_types::{AboutComputer, CommandError, CoreReply, CoreRequest, MESSAGE_MAX_BYTES};
use serde::{Deserialize, Serialize};

pub const LINK_VERSION: u32 = 2;
pub const LINK_HELLO_MAX_BYTES: usize = 64 * 1024;
pub const LINK_REQUEST_MAX_BYTES: usize = 2 * MESSAGE_MAX_BYTES;
pub const LINK_ANSWER_MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkHello {
    pub crewdeck_link: u32,
    pub version: String,
}

impl LinkHello {
    #[must_use]
    pub fn of_this_crewdeck() -> Self {
        Self {
            crewdeck_link: LINK_VERSION,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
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
pub enum LinkRefusal {
    NotRunning,
    CannotAnswerOthers,
    TurnedOff,
    #[serde(other)]
    Failed,
}

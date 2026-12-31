use crewdeck_types::AboutComputer;
use serde::{Deserialize, Serialize};

pub const LINK_VERSION: u32 = 1;
pub const LINK_LINE_MAX_BYTES: usize = 64 * 1024;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LinkAsk {
    Ping,
    About,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkAnswer {
    pub id: u64,
    pub result: LinkResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LinkResult {
    Pong,
    About {
        about: AboutComputer,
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

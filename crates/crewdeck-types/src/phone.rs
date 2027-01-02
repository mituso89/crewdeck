use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service_key::send_secret;
use crate::{AnswerCard, DeviceId, SecretText, UnknownVariant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PhoneRights {
    Look,
    Act,
}

impl PhoneRights {
    pub const ALL: [Self; 2] = [Self::Look, Self::Act];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Look => "look",
            Self::Act => "act",
        }
    }
}

impl fmt::Display for PhoneRights {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PhoneRights {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|rights| rights.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PushService {
    Apple,
    Google,
}

impl PushService {
    pub const ALL: [Self; 2] = [Self::Apple, Self::Google];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Google => "google",
        }
    }
}

impl fmt::Display for PushService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PushService {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|service| service.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Phone {
    pub device_id: DeviceId,
    pub name: String,
    pub rights: PhoneRights,
    pub joined_at_ms: i64,
    pub last_seen_at_ms: i64,
    pub notifications: Option<PhoneNotifications>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PhoneNotifications {
    pub push_service: PushService,
    pub last_shown_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WaitingPhone {
    pub device_id: DeviceId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PhonesView {
    pub phones: Vec<Phone>,
    pub waiting: Vec<WaitingPhone>,
    pub push_keys: Vec<PushService>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PhoneCode {
    pub address: String,
    #[serde(serialize_with = "send_secret")]
    pub code: SecretText,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LetPhoneIn {
    pub device_id: DeviceId,
    pub rights: PhoneRights,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SavePushKey {
    Apple {
        team_id: String,
        key_id: String,
        #[serde(serialize_with = "send_secret")]
        private_key: SecretText,
    },
    Google {
        #[serde(serialize_with = "send_secret")]
        service_account: SecretText,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnswerWithProof {
    pub answer: AnswerCard,
    pub proof: PhoneProof,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PhoneProof {
    pub signed_at_ms: i64,
    pub signature: String,
}

#[cfg(test)]
mod tests {
    use super::{PhoneCode, PhoneRights, PushService, SecretText};

    #[test]
    fn rights_and_services_read_back_from_their_stored_form() {
        for rights in PhoneRights::ALL {
            assert_eq!(rights.to_string().parse(), Ok(rights));
            assert_eq!(serde_json::to_value(rights).unwrap(), rights.as_str());
        }
        for service in PushService::ALL {
            assert_eq!(service.to_string().parse(), Ok(service));
            assert_eq!(serde_json::to_value(service).unwrap(), service.as_str());
        }
        assert!("all".parse::<PhoneRights>().is_err());
        assert!("web".parse::<PushService>().is_err());
    }

    #[test]
    fn a_printed_joining_code_is_hidden_but_still_sent() {
        let code = PhoneCode {
            address: "https://mini.example.ts.net".to_owned(),
            code: SecretText::new("481-207".to_owned()),
            expires_at_ms: 1,
        };
        let shown = format!("{code:?}");
        assert!(!shown.contains("481-207"), "{shown}");
        assert_eq!(serde_json::to_value(&code).unwrap()["code"], "481-207");
    }
}

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};

use crate::ServiceKeyId;

#[derive(Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(transparent)]
#[schemars(inline)]
pub struct SecretText(String);

impl SecretText {
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    #[must_use]
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretText(hidden)")
    }
}

pub(crate) fn send_secret<S: Serializer>(
    secret: &SecretText,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret.reveal())
}

pub(crate) fn send_optional_secret<S: Serializer>(
    secret: &Option<SecretText>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    secret
        .as_ref()
        .map(SecretText::reveal)
        .serialize(serializer)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceKey {
    pub id: ServiceKeyId,
    pub service: String,
    pub name: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub only_in_memory: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddServiceKey {
    pub service: String,
    pub name: String,
    #[serde(serialize_with = "send_secret")]
    pub value: SecretText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceServiceKey {
    pub service_key_id: ServiceKeyId,
    #[serde(serialize_with = "send_secret")]
    pub value: SecretText,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyLink {
    pub service: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRefusal {
    Missing(KeyLink),
    ValueMissing(KeyLink),
    Unreadable { link: KeyLink, reason: String },
}

impl fmt::Display for KeyRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(KeyLink { service, name }) => write!(
                formatter,
                "the key {name} for {service} is missing; add it again in Settings > Service keys or with crewdeck-cli service-key add"
            ),
            Self::ValueMissing(KeyLink { service, name }) => write!(
                formatter,
                "the key {name} for {service} is missing from this computer's key store; replace it in Settings > Service keys, or delete it and add it again with crewdeck-cli service-key"
            ),
            Self::Unreadable {
                link: KeyLink { service, name },
                reason,
            } => write!(
                formatter,
                "the key {name} for {service} could not be read: {reason}"
            ),
        }
    }
}

impl std::error::Error for KeyRefusal {}

pub type KeyAnswer<'a> = Pin<Box<dyn Future<Output = Result<SecretText, KeyRefusal>> + Send + 'a>>;

pub trait KeySource: Send + Sync {
    fn key<'a>(&'a self, link: &'a KeyLink) -> KeyAnswer<'a>;
}

#[derive(Clone, Default)]
pub struct Keys(Option<Arc<dyn KeySource>>);

impl Keys {
    #[must_use]
    pub fn new(source: Arc<dyn KeySource>) -> Self {
        Self(Some(source))
    }

    pub async fn key(&self, link: &KeyLink) -> Result<SecretText, KeyRefusal> {
        match &self.0 {
            Some(source) => source.key(link).await,
            None => Err(KeyRefusal::Missing(link.clone())),
        }
    }
}

impl fmt::Debug for Keys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Keys(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::{AddServiceKey, SecretText};

    #[test]
    fn a_secret_value_is_hidden_when_its_request_is_printed() {
        let request: AddServiceKey = serde_json::from_str(
            r#"{"service":"Azure DevOps","name":"Outreach","value":"top-secret"}"#,
        )
        .unwrap();
        assert_eq!(request.value, SecretText::new("top-secret".to_owned()));
        let shown = format!("{request:?}");
        assert!(shown.contains("Azure DevOps"), "{shown}");
        assert!(!shown.contains("top-secret"), "{shown}");
    }
}

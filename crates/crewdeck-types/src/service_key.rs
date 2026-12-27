use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddServiceKey {
    pub service: String,
    pub name: String,
    pub value: SecretText,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceServiceKey {
    pub service_key_id: ServiceKeyId,
    pub value: SecretText,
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

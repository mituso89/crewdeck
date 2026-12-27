use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_types::{HookMessageId, SecretText};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::{Error, Result};

pub const WEBHOOK_ID_HEADER: &str = "webhook-id";
pub const WEBHOOK_TIMESTAMP_HEADER: &str = "webhook-timestamp";
pub const WEBHOOK_SIGNATURE_HEADER: &str = "webhook-signature";

const KEY_PREFIX: &str = "whsec_";
const NEW_KEY_BYTES: usize = 32;
const MIN_KEY_BYTES: usize = 24;
const MAX_KEY_BYTES: usize = 64;
const SIGNATURE_VERSION: &str = "v1";

#[derive(Clone)]
pub struct SigningKey(Vec<u8>);

impl SigningKey {
    pub fn generate() -> Result<Self> {
        let mut bytes = vec![0; NEW_KEY_BYTES];
        getrandom::fill(&mut bytes).map_err(|error| Error::Random(error.to_string()))?;
        Ok(Self(bytes))
    }

    pub fn parse(text: &SecretText) -> Result<Self> {
        let encoded = text
            .reveal()
            .strip_prefix(KEY_PREFIX)
            .ok_or(Error::KeyPrefix)?;
        let Ok(bytes) = BASE64.decode(encoded) else {
            return Err(Error::KeyEncoding);
        };
        if !(MIN_KEY_BYTES..=MAX_KEY_BYTES).contains(&bytes.len()) {
            return Err(Error::KeyLength(bytes.len()));
        }
        Ok(Self(bytes))
    }

    #[must_use]
    pub fn to_secret_text(&self) -> SecretText {
        SecretText::new(format!("{KEY_PREFIX}{}", BASE64.encode(&self.0)))
    }

    pub fn sign(&self, id: HookMessageId, sent_at_s: i64, body: &str) -> Result<WebhookHeaders> {
        let id = id.to_string();
        let timestamp = sent_at_s.to_string();
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&self.0) else {
            return Err(Error::KeyLength(self.0.len()));
        };
        for part in [&id, ".", &timestamp, ".", body] {
            mac.update(part.as_bytes());
        }
        let signature = BASE64.encode(mac.finalize().into_bytes());
        Ok(WebhookHeaders {
            id,
            timestamp,
            signature: format!("{SIGNATURE_VERSION},{signature}"),
        })
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SigningKey(hidden)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookHeaders {
    id: String,
    timestamp: String,
    signature: String,
}

impl WebhookHeaders {
    #[must_use]
    pub fn pairs(&self) -> [(&'static str, &str); 3] {
        [
            (WEBHOOK_ID_HEADER, &self.id),
            (WEBHOOK_TIMESTAMP_HEADER, &self.timestamp),
            (WEBHOOK_SIGNATURE_HEADER, &self.signature),
        ]
    }
}

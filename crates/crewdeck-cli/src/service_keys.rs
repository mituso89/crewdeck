use std::io::{IsTerminal, Read};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use crewdeck_core::{MemorySecretStore, SecretStore, inside_wsl, system_secret_store};
use crewdeck_types::{AddServiceKey, SecretText, ServiceKey, ServiceKeyId, keys_stay_in_memory};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::{ApiError, ControlState, ask, clean_line, control_auth, unless_client_leaves};

const KEY_ANSWER_WAIT: Duration = Duration::from_secs(60);
const INPUT_MAX_BYTES: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeyRequest {
    id: ServiceKeyId,
}

pub(crate) fn key_store() -> Arc<dyn SecretStore> {
    if keys_stay_in_memory() {
        Arc::new(MemorySecretStore::default())
    } else {
        system_secret_store(inside_wsl())
    }
}

pub(crate) async fn list_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ServiceKey>>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { Ok(state.service_keys.list().await?) }).await
}

pub(crate) async fn add_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<AddServiceKey>,
) -> Result<Json<ServiceKey>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { Ok(state.service_keys.add(input).await?) }).await
}

pub(crate) async fn delete_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<KeyRequest>,
) -> Result<Json<()>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { Ok(state.service_keys.delete(input.id).await?) }).await
}

pub(crate) async fn add(data_dir: &Path, service: &str, name: &str) -> Result<(), String> {
    let value = tokio::task::spawn_blocking(|| secret_from_input("key"))
        .await
        .map_err(|error| error.to_string())??;
    let input = serde_json::json!({
        "service": service,
        "name": name,
        "value": value.reveal(),
    });
    let key: ServiceKey = ask(data_dir, "/service-keys/add", &input, KEY_ANSWER_WAIT).await?;
    println!("added {}", key_text(&key));
    Ok(())
}

pub(crate) async fn list(data_dir: &Path, json: bool) -> Result<(), String> {
    let keys: Vec<ServiceKey> = ask(data_dir, "/service-keys", &(), KEY_ANSWER_WAIT).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&keys).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if keys.is_empty() {
        println!("No service keys.");
    }
    for key in &keys {
        println!("{}", key_text(key));
    }
    Ok(())
}

pub(crate) async fn delete(data_dir: &Path, key_id: &str) -> Result<(), String> {
    let id: ServiceKeyId = key_id
        .parse()
        .map_err(|error| format!("service key id {key_id} is not a valid id: {error}"))?;
    let request = KeyRequest { id };
    let (): () = ask(data_dir, "/service-keys/delete", &request, KEY_ANSWER_WAIT).await?;
    println!("deleted service key {id}");
    Ok(())
}

pub(crate) fn secret_from_input(what: &str) -> Result<SecretText, String> {
    let input = std::io::stdin();
    if input.is_terminal() {
        return Err(format!(
            "the {what} is read from standard input, so that it never shows on the screen or in the shell history; pass it with a pipe or with < and a file"
        ));
    }
    let mut value = String::new();
    input
        .take(INPUT_MAX_BYTES)
        .read_to_string(&mut value)
        .map_err(|error| format!("the {what} could not be read from standard input: {error}"))?;
    let value = value.strip_prefix('\u{feff}').unwrap_or(&value);
    Ok(SecretText::new(value.to_owned()))
}

fn key_text(key: &ServiceKey) -> String {
    let mut text = format!(
        "{}  {}  {}  saved {}",
        key.id,
        clean_line(&key.service),
        clean_line(&key.name),
        day(key.updated_at_ms)
    );
    if let Some(reason) = &key.only_in_memory {
        text.push_str(&format!(
            "\n  only until this core stops, because the key store of this computer could not be used: {}",
            clean_line(reason)
        ));
    }
    text
}

pub(crate) fn day(at_ms: i64) -> String {
    Timestamp::from_millisecond(at_ms).map_or_else(
        |_| at_ms.to_string(),
        |at| TimeZone::system().to_datetime(at).date().to_string(),
    )
}

#[cfg(test)]
mod tests {
    use crewdeck_types::{ServiceKey, ServiceKeyId};

    use super::{day, key_text};

    #[test]
    fn a_key_that_is_only_in_memory_says_so_with_the_reason() {
        let mut key = ServiceKey {
            id: ServiceKeyId::new(),
            service: "GitLab".to_owned(),
            name: "work".to_owned(),
            created_at_ms: 1_798_400_000_000,
            updated_at_ms: 1_798_400_000_000,
            only_in_memory: None,
        };
        let saved = format!("{}  GitLab  work  saved {}", key.id, day(key.updated_at_ms));
        assert_eq!(key_text(&key), saved);
        key.only_in_memory = Some("no secret\nservice".to_owned());
        assert_eq!(
            key_text(&key),
            format!(
                "{saved}\n  only until this core stops, because the key store of this computer could not be used: no secret\\nservice"
            )
        );
    }
}

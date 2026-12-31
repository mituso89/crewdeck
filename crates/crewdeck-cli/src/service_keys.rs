use std::io::{IsTerminal, Read};
use std::path::Path;
use std::time::Duration;

use crewdeck_types::{
    AddServiceKey, CoreAnswer, CoreCommand, SecretText, ServiceKey, ServiceKeyId,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::{OTHER_ANSWER, ask, clean_line};

const KEY_ANSWER_WAIT: Duration = Duration::from_secs(60);
const INPUT_MAX_BYTES: u64 = 64 * 1024;

async fn ask_keys(data_dir: &Path, command: CoreCommand) -> Result<Vec<ServiceKey>, String> {
    match ask(data_dir, command, KEY_ANSWER_WAIT).await? {
        CoreAnswer::ServiceKeys(keys) => Ok(keys),
        _ => Err(OTHER_ANSWER.to_owned()),
    }
}

pub(crate) async fn add(data_dir: &Path, service: &str, name: &str) -> Result<(), String> {
    let value = tokio::task::spawn_blocking(|| secret_from_input("key"))
        .await
        .map_err(|error| error.to_string())??;
    let input = AddServiceKey {
        service: service.to_owned(),
        name: name.to_owned(),
        value,
    };
    let keys = ask_keys(data_dir, CoreCommand::AddServiceKey(input)).await?;
    let key = keys.iter().max_by_key(|key| key.id).ok_or(OTHER_ANSWER)?;
    println!("added {}", key_text(key));
    Ok(())
}

pub(crate) async fn list(data_dir: &Path, json: bool) -> Result<(), String> {
    let keys = ask_keys(data_dir, CoreCommand::ServiceKeys).await?;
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
    ask_keys(
        data_dir,
        CoreCommand::DeleteServiceKey { service_key_id: id },
    )
    .await?;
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

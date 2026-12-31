use std::path::Path;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use crewdeck_types::{CodeHostId, CodeHostKind, CodeHostToken, CodeHostView, SaveCodeHost};
use serde::{Deserialize, Serialize};

use crate::service_keys::{day, secret_from_input};
use crate::{ApiError, ControlState, ask, clean_line, control_auth, unless_client_leaves};

const HOST_ANSWER_WAIT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum KindChoice {
    Gitlab,
    AzureDevops,
}

impl From<KindChoice> for CodeHostKind {
    fn from(choice: KindChoice) -> Self {
        match choice {
            KindChoice::Gitlab => Self::GitLab,
            KindChoice::AzureDevops => Self::AzureDevOps,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostRequest {
    id: CodeHostId,
}

pub(crate) async fn list_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
) -> Result<Json<Vec<CodeHostView>>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { state.code_hosts.list().await }).await
}

pub(crate) async fn add_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<SaveCodeHost>,
) -> Result<Json<Vec<CodeHostView>>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        state.code_hosts.save(input).await?;
        state.code_hosts.list().await
    })
    .await
}

pub(crate) async fn delete_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<HostRequest>,
) -> Result<Json<()>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { state.code_hosts.remove(input.id).await }).await
}

pub(crate) async fn add(data_dir: &Path, kind: KindChoice, address: &str) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| secret_from_input("token"))
        .await
        .map_err(|error| error.to_string())??;
    let input = serde_json::json!({
        "kind": CodeHostKind::from(kind),
        "address": address,
        "token": token.reveal(),
    });
    let hosts: Vec<CodeHostView> =
        ask(data_dir, "/code-hosts/add", &input, HOST_ANSWER_WAIT).await?;
    println!("saved");
    print(&hosts);
    Ok(())
}

pub(crate) async fn list(data_dir: &Path, json: bool) -> Result<(), String> {
    let hosts: Vec<CodeHostView> = ask(data_dir, "/code-hosts", &(), HOST_ANSWER_WAIT).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&hosts).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if hosts.is_empty() {
        println!("No code hosts.");
    }
    print(&hosts);
    Ok(())
}

pub(crate) async fn delete(data_dir: &Path, host_id: &str) -> Result<(), String> {
    let id: CodeHostId = host_id
        .parse()
        .map_err(|error| format!("code host id {host_id} is not a valid id: {error}"))?;
    let request = HostRequest { id };
    let (): () = ask(data_dir, "/code-hosts/delete", &request, HOST_ANSWER_WAIT).await?;
    println!("deleted code host {id} and its access token");
    Ok(())
}

fn print(hosts: &[CodeHostView]) {
    for host in hosts {
        println!("{}", host_text(host));
    }
}

fn host_text(host: &CodeHostView) -> String {
    let token = match &host.token {
        CodeHostToken::Saved { updated_at_ms } => format!("token saved {}", day(*updated_at_ms)),
        CodeHostToken::OnlyInMemory { reason } => format!(
            "token kept only until this core stops, because the key store of this computer could not be used: {}",
            clean_line(reason)
        ),
        CodeHostToken::Missing => "token missing, add it again".to_owned(),
    };
    format!(
        "{}  {}  {}  {token}",
        host.id,
        host.kind.name(),
        clean_line(&host.address)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_says_what_happened_to_its_token() {
        let mut host = CodeHostView {
            id: CodeHostId::new(),
            address: "gitlab.com".to_owned(),
            kind: CodeHostKind::GitLab,
            token: CodeHostToken::Missing,
        };
        let start = format!("{}  GitLab  gitlab.com  ", host.id);
        assert_eq!(
            host_text(&host),
            format!("{start}token missing, add it again")
        );
        host.token = CodeHostToken::OnlyInMemory {
            reason: "no secret\nservice".to_owned(),
        };
        assert!(
            host_text(&host).ends_with("could not be used: no secret\\nservice"),
            "{}",
            host_text(&host)
        );
        host.token = CodeHostToken::Saved {
            updated_at_ms: 1_798_400_000_000,
        };
        assert_eq!(
            host_text(&host),
            format!("{start}token saved {}", day(1_798_400_000_000))
        );
    }
}

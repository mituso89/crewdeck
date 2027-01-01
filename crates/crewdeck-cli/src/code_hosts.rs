use std::path::Path;
use std::time::Duration;

use crewdeck_types::{
    CodeHostId, CodeHostKind, CodeHostToken, CodeHostView, CoreAnswer, CoreCommand, SaveCodeHost,
};

use crate::service_keys::{day, secret_from_input};
use crate::{OTHER_ANSWER, ask, clean_line};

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

async fn ask_hosts(data_dir: &Path, command: CoreCommand) -> Result<Vec<CodeHostView>, String> {
    match ask(data_dir, command, HOST_ANSWER_WAIT).await? {
        CoreAnswer::CodeHosts(hosts) => Ok(hosts),
        _ => Err(OTHER_ANSWER.to_owned()),
    }
}

pub(crate) async fn add(data_dir: &Path, kind: KindChoice, address: &str) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| secret_from_input("token"))
        .await
        .map_err(|error| error.to_string())??;
    let input = SaveCodeHost {
        kind: kind.into(),
        address: address.to_owned(),
        token,
    };
    let hosts = ask_hosts(data_dir, CoreCommand::SaveCodeHost(input)).await?;
    println!("saved");
    print(&hosts);
    Ok(())
}

pub(crate) async fn list(data_dir: &Path, json: bool) -> Result<(), String> {
    let hosts = ask_hosts(data_dir, CoreCommand::CodeHosts).await?;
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
    ask_hosts(data_dir, CoreCommand::RemoveCodeHost { code_host_id: id }).await?;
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

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use crewdeck_types::{
    AddHook, AddedHook, Hook, HookEvent, HookId, HookKind, HookRun, Project, SetHookEnabled,
};
use serde::{Deserialize, Serialize};

use crate::service_keys::secret_from_input;
use crate::{
    ApiError, ControlState, absolute_project_path, ask, clean_line, control_auth,
    unless_client_leaves,
};

const HOOK_ANSWER_WAIT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AddRequest {
    project_path: Option<String>,
    hook: AddHook,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HookRequest {
    id: HookId,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Listed {
    hooks: Vec<Hook>,
    projects: Vec<Project>,
}

pub(crate) struct NewHook {
    pub(crate) kind: HookKind,
    pub(crate) name: String,
    pub(crate) events: Vec<HookEvent>,
    pub(crate) command: Vec<String>,
}

pub(crate) async fn list_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
) -> Result<Json<Listed>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        Ok(Listed {
            hooks: state.hooks.list().await?,
            projects: crewdeck_core::read(&state.store, |reader| reader.projects()).await?,
        })
    })
    .await
}

pub(crate) async fn add_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<AddRequest>,
) -> Result<Json<AddedHook>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move {
        let AddRequest {
            project_path,
            mut hook,
        } = input;
        if let Some(path) = project_path {
            let project = crewdeck_core::ensure_project(&state.store, Path::new(&path)).await?;
            hook.project_id = Some(project.id);
        }
        Ok(state.hooks.add(hook).await?)
    })
    .await
}

pub(crate) async fn enable_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<SetHookEnabled>,
) -> Result<Json<Vec<Hook>>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { Ok(state.hooks.set_enabled(input).await?) }).await
}

pub(crate) async fn delete_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<HookRequest>,
) -> Result<Json<Vec<Hook>>, ApiError> {
    control_auth(&headers, &state.token)?;
    unless_client_leaves(async move { Ok(state.hooks.delete(input.id).await?) }).await
}

pub(crate) async fn add(
    data_dir: &Path,
    project: Option<PathBuf>,
    new: NewHook,
) -> Result<(), String> {
    let NewHook {
        kind,
        name,
        events,
        command,
    } = new;
    let project_path = project
        .map(|project| absolute_project_path(Some(project)))
        .transpose()?;
    let address = if kind.runs_a_program() {
        None
    } else {
        let read = tokio::task::spawn_blocking(|| secret_from_input("address"));
        Some(read.await.map_err(|error| error.to_string())??)
    };
    let input = serde_json::json!({
        "projectPath": project_path,
        "hook": {
            "name": name,
            "projectId": null,
            "kind": kind,
            "events": events,
            "address": address.as_ref().map(crewdeck_types::SecretText::reveal),
            "command": (!command.is_empty()).then_some(command),
        },
    });
    let added: AddedHook = ask(data_dir, "/hooks/add", &input, HOOK_ANSWER_WAIT).await?;
    println!("added hook {}", added.hook_id);
    if let Some(key) = added.signing_key {
        println!("signing key, shown only this once: {key}");
    }
    Ok(())
}

pub(crate) async fn list(data_dir: &Path, json: bool) -> Result<(), String> {
    let Listed { hooks, projects } = ask(data_dir, "/hooks", &(), HOOK_ANSWER_WAIT).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&hooks).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if hooks.is_empty() {
        println!("No hooks.");
    }
    for hook in &hooks {
        println!("{}", hook_text(hook, &projects));
    }
    Ok(())
}

pub(crate) async fn set_enabled(data_dir: &Path, hook_id: &str, on: bool) -> Result<(), String> {
    let hook_id = parse_id(hook_id)?;
    let request = SetHookEnabled { hook_id, on };
    let _: Vec<Hook> = ask(data_dir, "/hooks/enable", &request, HOOK_ANSWER_WAIT).await?;
    println!("turned {} hook {hook_id}", if on { "on" } else { "off" });
    Ok(())
}

pub(crate) async fn delete(data_dir: &Path, hook_id: &str) -> Result<(), String> {
    let id = parse_id(hook_id)?;
    let request = HookRequest { id };
    let _: Vec<Hook> = ask(data_dir, "/hooks/delete", &request, HOOK_ANSWER_WAIT).await?;
    println!("deleted hook {id}");
    Ok(())
}

fn parse_id(hook_id: &str) -> Result<HookId, String> {
    hook_id
        .parse()
        .map_err(|error| format!("hook id {hook_id} is not a valid id: {error}"))
}

fn kind_name(kind: HookKind) -> &'static str {
    match kind {
        HookKind::BeforeStart => "before-start",
        HookKind::Webhook | HookKind::Slack | HookKind::Teams | HookKind::Script => kind.as_str(),
    }
}

fn hook_text(hook: &Hook, projects: &[Project]) -> String {
    let project = hook.project_id.map_or("all projects", |id| {
        projects
            .iter()
            .find(|project| project.id == id)
            .map_or("a removed project", |project| project.name.as_str())
    });
    let state = match (&hook.paused_reason, hook.enabled) {
        (Some(reason), _) => format!("paused: {}", clean_line(reason)),
        (None, true) => "on".to_owned(),
        (None, false) => "off".to_owned(),
    };
    let mut text = format!(
        "{}  {}  {}  {}  {state}",
        hook.id,
        kind_name(hook.kind),
        clean_line(&hook.name),
        clean_line(project),
    );
    if !hook.events.is_empty() {
        let events = hook.events.iter().map(|event| event.as_str());
        text.push_str(&format!(
            "\n  events: {}",
            events.collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(command) = &hook.command {
        text.push_str(&format!("\n  runs: {}", clean_line(&command.join(" "))));
    }
    if let Some(problem) = &hook.key_problem {
        text.push_str(&format!("\n  {}", clean_line(problem)));
    }
    if let Some(run) = hook.runs.first() {
        text.push_str(&format!("\n  last run: {}", run_text(run)));
    }
    text
}

fn run_text(run: &HookRun) -> String {
    let result = match (run.succeeded, run.next_try_at_ms) {
        (Some(true), _) => "succeeded",
        (Some(false), _) => "failed",
        (None, Some(_)) if run.tries > 0 => "will be tried again",
        (None, Some(_)) => "waiting",
        (None, None) => "running",
    };
    let detail = run
        .detail
        .as_deref()
        .map(|detail| format!(": {}", clean_line(detail)))
        .unwrap_or_default();
    format!(
        "{} for {} {result}{detail}",
        run.event,
        clean_line(&run.task)
    )
}

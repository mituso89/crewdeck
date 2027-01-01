use std::path::{Path, PathBuf};
use std::time::Duration;

use crewdeck_store::Reader;
use crewdeck_types::{
    AddHook, CoreAnswer, CoreCommand, Hook, HookEvent, HookId, HookKind, HookRun, Project,
    SetHookEnabled,
};

use crate::service_keys::secret_from_input;
use crate::{
    OTHER_ANSWER, ask, clean_line, ensure_project, read_database, require_running_core, send,
};

const HOOK_ANSWER_WAIT: Duration = Duration::from_secs(60);

pub(crate) struct NewHook {
    pub(crate) kind: HookKind,
    pub(crate) name: String,
    pub(crate) events: Vec<HookEvent>,
    pub(crate) command: Vec<String>,
}

async fn ask_hooks(data_dir: &Path, command: CoreCommand) -> Result<Vec<Hook>, String> {
    match ask(data_dir, command, HOOK_ANSWER_WAIT).await? {
        CoreAnswer::Hooks(hooks) => Ok(hooks),
        _ => Err(OTHER_ANSWER.to_owned()),
    }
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
    let address = if kind.runs_a_program() {
        None
    } else {
        let read = tokio::task::spawn_blocking(|| secret_from_input("address"));
        Some(read.await.map_err(|error| error.to_string())??)
    };
    let control = require_running_core(data_dir).await?;
    let project_id = match project {
        Some(path) => Some(ensure_project(data_dir, &control, Some(path)).await?.id),
        None => None,
    };
    let add = CoreCommand::AddHook(AddHook {
        name,
        project_id,
        kind,
        events,
        address,
        command: (!command.is_empty()).then_some(command),
    });
    let CoreAnswer::AddedHook(added) = send(&control, add, HOOK_ANSWER_WAIT).await? else {
        return Err(OTHER_ANSWER.to_owned());
    };
    println!("added hook {}", added.hook_id);
    if let Some(key) = added.signing_key {
        println!("signing key, shown only this once: {key}");
    }
    Ok(())
}

pub(crate) async fn list(data_dir: &Path, json: bool) -> Result<(), String> {
    let hooks = ask_hooks(data_dir, CoreCommand::Hooks).await?;
    let projects = read_database(data_dir, Reader::projects)
        .await?
        .unwrap_or_default();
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
    let change = CoreCommand::SetHookEnabled(SetHookEnabled { hook_id, on });
    ask_hooks(data_dir, change).await?;
    println!("turned {} hook {hook_id}", if on { "on" } else { "off" });
    Ok(())
}

pub(crate) async fn delete(data_dir: &Path, hook_id: &str) -> Result<(), String> {
    let hook_id = parse_id(hook_id)?;
    ask_hooks(data_dir, CoreCommand::DeleteHook { hook_id }).await?;
    println!("deleted hook {hook_id}");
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

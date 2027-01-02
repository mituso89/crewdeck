mod ts;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crewdeck_types::{
    AddComputer, AddDirection, AddHook, AddProject, AddProjectCheck, AddProjectOn, AddServiceKey,
    AddedComputer, AddedHook, AgentModel, AgentModelOption, AgentSession, AgentStatusView,
    AllowAndRemember, AnswerCard, AttachmentContent, Card, CardSharing, ChangeComputer,
    ChangedComputer, ClipboardPicture, CodeHostView, CommandError, ComputerMoveResult,
    ComputerMoveView, ComputerSignIns, ComputerView, Conversation, CoreReply, CoreRequest,
    CreateSchedule, Direction, DroppedFiles, FileDrag, HookMessage, InboxMessage, KeyBinding,
    KeyboardView, MergeFileDiff, MergeFileRequest, MergeFiles, MergeReview, MessageSent, MessageTo,
    MoveResult, MoveTask, MoveToComputer, MoveView, MoveWaitsForCopy, MovedTasks,
    NotificationsChanged, OpenMovedTask, OtherComputer, OtherConversation, PictureSupport, Project,
    ProjectCheck, ProjectCommand, RememberedCommand, RemoveProject, ReplaceServiceKey,
    SaveCodeHost, Schedule, ServiceKey, SetAppSwitch, SetAssistantAgent, SetCheckMinutes,
    SetFinishMode, SetHookEnabled, SetKeyBindings, SetProjectAgent, SetProjectBuilderModel,
    SetProjectCare, SetProjectReviewerModel, SetReviewerAgent, SetSchedulePaused, SetShareCards,
    SetWorkerLocation, SettingsView, ShareCard, Snapshot, StartupView, SteerTask, StoreChanged,
    SubmitText, Task, TaskEvent, TaskRecord, TaskStartedAgain, Timer, UpdateComputer,
    UpdateDirection, UpdateView, UpdatedComputer, WaitingMessage,
};
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

const SCHEMA_FILE: &str = "crewdeck.schema.json";
const TS_FILE: &str = "crewdeck.ts";
const USAGE: &str = "usage: cargo xtask contract [--check]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let check = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["contract"] => false,
        ["contract", "--check"] => true,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(check) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(check: bool) -> Result<(), String> {
    let dir = contract_dir();
    let outputs = generate()?;
    if !check {
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        for (name, content) in &outputs {
            let path = dir.join(name);
            fs::write(&path, content).map_err(|e| format!("write {}: {e}", path.display()))?;
        }
        return Ok(());
    }
    let stale: Vec<&str> = outputs
        .iter()
        .filter(|(name, content)| {
            fs::read_to_string(dir.join(name)).ok().as_deref() != Some(content)
        })
        .map(|(name, _)| *name)
        .collect();
    if stale.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "contract/ is out of date ({}); run `cargo xtask contract` and commit the result",
            stale.join(", ")
        ))
    }
}

fn contract_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contract")
}

fn generate() -> Result<[(&'static str, String); 2], String> {
    let schema = schema_document();
    let defs = schema["$defs"].as_object().ok_or("schema has no $defs")?;
    let mut json = serde_json::to_string_pretty(&schema).map_err(|e| e.to_string())?;
    json.push('\n');
    let ts = ts::render(defs, SCHEMA_FILE)?;
    Ok([(SCHEMA_FILE, json), (TS_FILE, ts)])
}

fn schema_document() -> Value {
    let mut generator = SchemaSettings::draft2020_12().into_generator();
    generator.subschema_for::<Project>();
    generator.subschema_for::<Task>();
    generator.subschema_for::<TaskEvent>();
    generator.subschema_for::<Card>();
    generator.subschema_for::<AgentSession>();
    generator.subschema_for::<InboxMessage>();
    generator.subschema_for::<Timer>();
    generator.subschema_for::<Snapshot>();
    generator.subschema_for::<Conversation>();
    generator.subschema_for::<SubmitText>();
    generator.subschema_for::<AnswerCard>();
    generator.subschema_for::<TaskRecord>();
    generator.subschema_for::<SteerTask>();
    generator.subschema_for::<TaskStartedAgain>();
    generator.subschema_for::<MoveView>();
    generator.subschema_for::<MoveTask>();
    generator.subschema_for::<MoveResult>();
    generator.subschema_for::<MovedTasks>();
    generator.subschema_for::<OpenMovedTask>();
    generator.subschema_for::<ComputerMoveView>();
    generator.subschema_for::<MoveToComputer>();
    generator.subschema_for::<ComputerMoveResult>();
    generator.subschema_for::<MoveWaitsForCopy>();
    generator.subschema_for::<StartupView>();
    generator.subschema_for::<StoreChanged>();
    generator.subschema_for::<NotificationsChanged>();
    generator.subschema_for::<CommandError>();
    generator.subschema_for::<SettingsView>();
    generator.subschema_for::<AgentModel>();
    generator.subschema_for::<AgentModelOption>();
    generator.subschema_for::<AgentStatusView>();
    generator.subschema_for::<AddProject>();
    generator.subschema_for::<RemoveProject>();
    generator.subschema_for::<SetAppSwitch>();
    generator.subschema_for::<SetProjectCare>();
    generator.subschema_for::<SetProjectReviewerModel>();
    generator.subschema_for::<SetProjectBuilderModel>();
    generator.subschema_for::<SetWorkerLocation>();
    generator.subschema_for::<SetFinishMode>();
    generator.subschema_for::<KeyBinding>();
    generator.subschema_for::<KeyboardView>();
    generator.subschema_for::<SetKeyBindings>();
    generator.subschema_for::<Schedule>();
    generator.subschema_for::<CreateSchedule>();
    generator.subschema_for::<SetSchedulePaused>();
    generator.subschema_for::<SetProjectAgent>();
    generator.subschema_for::<SetAssistantAgent>();
    generator.subschema_for::<SetReviewerAgent>();
    generator.subschema_for::<Direction>();
    generator.subschema_for::<AddDirection>();
    generator.subschema_for::<UpdateDirection>();
    generator.subschema_for::<ServiceKey>();
    generator.subschema_for::<AddServiceKey>();
    generator.subschema_for::<ReplaceServiceKey>();
    generator.subschema_for::<CodeHostView>();
    generator.subschema_for::<SaveCodeHost>();
    generator.subschema_for::<ComputerView>();
    generator.subschema_for::<AddComputer>();
    generator.subschema_for::<AddedComputer>();
    generator.subschema_for::<UpdateComputer>();
    generator.subschema_for::<UpdatedComputer>();
    generator.subschema_for::<OtherComputer>();
    generator.subschema_for::<OtherConversation>();
    generator.subschema_for::<MessageTo>();
    generator.subschema_for::<MessageSent>();
    generator.subschema_for::<WaitingMessage>();
    generator.subschema_for::<AddProjectOn>();
    generator.subschema_for::<ChangeComputer>();
    generator.subschema_for::<ChangedComputer>();
    generator.subschema_for::<ComputerSignIns>();
    generator.subschema_for::<AllowAndRemember>();
    generator.subschema_for::<ProjectCommand>();
    generator.subschema_for::<RememberedCommand>();
    generator.subschema_for::<ProjectCheck>();
    generator.subschema_for::<AddProjectCheck>();
    generator.subschema_for::<SetCheckMinutes>();
    generator.subschema_for::<AttachmentContent>();
    generator.subschema_for::<ClipboardPicture>();
    generator.subschema_for::<DroppedFiles>();
    generator.subschema_for::<FileDrag>();
    generator.subschema_for::<PictureSupport>();
    generator.subschema_for::<MergeReview>();
    generator.subschema_for::<MergeFiles>();
    generator.subschema_for::<MergeFileRequest>();
    generator.subschema_for::<MergeFileDiff>();
    generator.subschema_for::<UpdateView>();
    generator.subschema_for::<CardSharing>();
    generator.subschema_for::<ShareCard>();
    generator.subschema_for::<SetShareCards>();
    generator.subschema_for::<HookMessage>();
    generator.subschema_for::<AddHook>();
    generator.subschema_for::<AddedHook>();
    generator.subschema_for::<SetHookEnabled>();
    generator.subschema_for::<CoreRequest>();
    generator.subschema_for::<CoreReply>();
    let mut defs: Vec<(String, Value)> = generator.take_definitions(true).into_iter().collect();
    defs.sort_by(|a, b| a.0.cmp(&b.0));
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "crewdeck contract",
        "$defs": defs.into_iter().collect::<Map<String, Value>>(),
    })
}

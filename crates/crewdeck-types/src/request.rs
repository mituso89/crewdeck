use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AddDirection, AddHook, AddProject, AddProjectCheck, AddServiceKey, AgentKind, AllowAndRemember,
    AnswerCard, AnswerWithProof, AttachmentId, CardId, CheckId, CodeHostId, CreateReminder,
    CreateSchedule, DeviceId, DirectMoveStep, DirectionId, HookId, LetPhoneIn, MergeFileRequest,
    MoveTask, OpenMovedTask, PlaceProject, ProjectCommand, ProjectId, PushService, ReminderId,
    RemoveProject, ReplaceServiceKey, RequestId, SaveCodeHost, SavePushKey, ScheduleId,
    SecondTarget, ServiceKeyId, SetAppSwitch, SetAssistantAgent, SetCheckMinutes, SetCrewLimits,
    SetFinishMode, SetHookEnabled, SetMergeByItself, SetProjectAgent, SetProjectBuilderModel,
    SetProjectCare, SetProjectReviewerModel, SetReviewerAgent, SetSchedulePaused, SetShareCards,
    SetTicketSettings, SetTicketWatch, SetWorkerLocation, ShareCard, SteerTask, SubmitText, TaskId,
    UpdateDirection,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CoreRequest {
    pub id: RequestId,
    pub device_id: DeviceId,
    pub command: CoreCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    content = "input",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CoreCommand {
    Snapshot,
    FirstStart,
    Conversation,
    SubmitText(SubmitText),
    AttachmentContent { attachment_id: AttachmentId },
    PictureSupport { project_id: ProjectId },
    AnswerCard(AnswerCard),
    AllowAndRemember(AllowAndRemember),
    TaskRecord { task_id: TaskId },
    StartTaskAgain { task_id: TaskId },
    SteerTask(SteerTask),
    MovePreview { task_id: TaskId },
    MoveTask(MoveTask),
    MovedTasks,
    OpenMovedTask(OpenMovedTask),
    DirectMove(DirectMoveStep),
    Schedules,
    CreateSchedule(CreateSchedule),
    SetSchedulePaused(SetSchedulePaused),
    DeleteSchedule { schedule_id: ScheduleId },
    Directions,
    AddDirection(AddDirection),
    UpdateDirection(UpdateDirection),
    DeleteDirection { direction_id: DirectionId },
    MergeReview { card_id: CardId },
    MergeFiles { card_id: CardId },
    MergeFileDiff(MergeFileRequest),
    CardSharing { card_id: CardId },
    CreatingLink,
    ShareCard(ShareCard),
    RemoveCardLink { card_id: CardId },
    Settings,
    SetAppSwitch(SetAppSwitch),
    SetAssistantAgent(SetAssistantAgent),
    SetReviewerAgent(SetReviewerAgent),
    RemoveAnthropicKey,
    CheckAgents,
    CheckAgent { agent: AgentKind },
    AddProject(AddProject),
    PlaceProject(Box<PlaceProject>),
    LeavingProject { project_id: ProjectId },
    SignIns,
    RemoveProject(RemoveProject),
    SetProjectCare(SetProjectCare),
    SetProjectReviewerModel(SetProjectReviewerModel),
    SetProjectBuilderModel(SetProjectBuilderModel),
    SetProjectAgent(SetProjectAgent),
    SetProjectWorkerLocation(SetWorkerLocation),
    SetProjectFinishMode(SetFinishMode),
    SetSecondTarget(SecondTarget),
    RemoveSecondTarget { project_id: ProjectId },
    SetTicketSettings(SetTicketSettings),
    RemoveTicketSettings { project_id: ProjectId },
    SetShareCards(SetShareCards),
    RememberCommand(ProjectCommand),
    ForgetCommand(ProjectCommand),
    AddProjectCheck(AddProjectCheck),
    SetCheckMinutes(SetCheckMinutes),
    DeleteProjectCheck { check_id: CheckId },
    CleanCheckFolder { project_id: ProjectId },
    CodeHosts,
    SaveCodeHost(SaveCodeHost),
    RemoveCodeHost { code_host_id: CodeHostId },
    Hooks,
    AddHook(AddHook),
    SetHookEnabled(SetHookEnabled),
    DeleteHook { hook_id: HookId },
    ServiceKeys,
    AddServiceKey(AddServiceKey),
    ReplaceServiceKey(ReplaceServiceKey),
    DeleteServiceKey { service_key_id: ServiceKeyId },
    Copies,
    ForgetCopy { device_id: DeviceId },
    CloseTakenOver,
    AnswerWithProof(AnswerWithProof),
    Phones,
    AddPhone,
    LetPhoneIn(LetPhoneIn),
    RemovePhone { device_id: DeviceId },
    SavePushKey(SavePushKey),
    RemovePushKey { push_service: PushService },
    SendTestNotification { device_id: DeviceId },
    SetCrewLimits(SetCrewLimits),
    SetMergeByItself(SetMergeByItself),
    Reminders,
    CreateReminder(CreateReminder),
    DeleteReminder { reminder_id: ReminderId },
    SetTicketWatch(SetTicketWatch),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoneRequest {
    Reads,
    Acts,
    ActsWithProof,
}

impl PhoneRequest {
    #[must_use]
    pub fn of(command: &CoreCommand) -> Option<Self> {
        match command {
            CoreCommand::Snapshot
            | CoreCommand::Conversation
            | CoreCommand::TaskRecord { .. }
            | CoreCommand::AttachmentContent { .. }
            | CoreCommand::MergeReview { .. }
            | CoreCommand::MergeFiles { .. }
            | CoreCommand::MergeFileDiff(_) => Some(Self::Reads),
            CoreCommand::AnswerCard(_) | CoreCommand::SubmitText(_) | CoreCommand::SteerTask(_) => {
                Some(Self::Acts)
            }
            CoreCommand::AnswerWithProof(_) => Some(Self::ActsWithProof),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use schemars::schema_for;
    use serde_json::{Value, json};

    use super::{CoreCommand, CoreRequest, PhoneRequest};

    const ID: &str = "018f3f3c-7f42-7000-8000-000000000001";
    const OTHER: &str = "018f3f3c-7f42-7000-8000-000000000002";

    fn commands() -> Vec<Value> {
        let project = |field: &str, value: Value| json!({ "projectId": ID, field: value });
        let with_input = |kind: &str, input: Value| json!({ "kind": kind, "input": input });
        let mut commands = [
            "snapshot",
            "firstStart",
            "conversation",
            "movedTasks",
            "schedules",
            "directions",
            "creatingLink",
            "settings",
            "removeAnthropicKey",
            "checkAgents",
            "codeHosts",
            "hooks",
            "serviceKeys",
            "copies",
            "closeTakenOver",
            "signIns",
            "phones",
            "addPhone",
            "reminders",
        ]
        .map(|kind| json!({ "kind": kind }))
        .to_vec();
        commands.extend(
            [
                ("attachmentContent", "attachmentId"),
                ("pictureSupport", "projectId"),
                ("allowAndRemember", "cardId"),
                ("forgetCopy", "deviceId"),
                ("taskRecord", "taskId"),
                ("startTaskAgain", "taskId"),
                ("movePreview", "taskId"),
                ("deleteSchedule", "scheduleId"),
                ("deleteDirection", "directionId"),
                ("mergeReview", "cardId"),
                ("mergeFiles", "cardId"),
                ("cardSharing", "cardId"),
                ("removeCardLink", "cardId"),
                ("removeProject", "projectId"),
                ("leavingProject", "projectId"),
                ("deleteProjectCheck", "checkId"),
                ("cleanCheckFolder", "projectId"),
                ("removeSecondTarget", "projectId"),
                ("removeTicketSettings", "projectId"),
                ("removeCodeHost", "codeHostId"),
                ("deleteHook", "hookId"),
                ("deleteServiceKey", "serviceKeyId"),
                ("removePhone", "deviceId"),
                ("sendTestNotification", "deviceId"),
                ("deleteReminder", "reminderId"),
            ]
            .map(|(kind, field)| with_input(kind, json!({ field: ID }))),
        );
        commands.extend(
            [
                (
                    "submitText",
                    json!({
                        "projectId": ID,
                        "text": "fix it",
                        "attachments": [{ "name": "a.txt", "base64": "YQ==" }]
                    }),
                ),
                (
                    "answerCard",
                    json!({ "cardId": ID, "optionId": "land", "note": null }),
                ),
                ("steerTask", json!({ "taskId": ID, "text": "use main" })),
                ("moveTask", json!({ "taskId": ID, "version": "v1" })),
                ("openMovedTask", json!({ "projectId": ID, "id": OTHER })),
                (
                    "directMove",
                    json!({ "kind": "open", "id": OTHER, "commit": "c", "projectId": ID }),
                ),
                (
                    "createSchedule",
                    json!({
                        "projectId": ID,
                        "name": "Morning",
                        "text": "check the build",
                        "rule": { "days": ["monday"], "hour": 9, "minute": 0, "timezone": "UTC" }
                    }),
                ),
                (
                    "setSchedulePaused",
                    json!({ "scheduleId": ID, "paused": true }),
                ),
                ("addDirection", project("text", json!("small commits"))),
                (
                    "updateDirection",
                    json!({ "directionId": OTHER, "projectId": null, "text": "small commits" }),
                ),
                ("mergeFileDiff", json!({ "cardId": ID, "index": 0 })),
                (
                    "shareCard",
                    json!({
                        "cardId": ID,
                        "preview": {
                            "account": "tester",
                            "fileName": "card.md",
                            "description": "a card",
                            "text": "Land it?"
                        }
                    }),
                ),
                (
                    "setAppSwitch",
                    json!({ "switch": "stayAwake", "on": false }),
                ),
                ("setAssistantAgent", json!({ "agent": "claude" })),
                ("setReviewerAgent", json!({ "agent": null })),
                ("checkAgent", json!({ "agent": "devin" })),
                ("addProject", json!({ "path": "/repos/harbor" })),
                (
                    "placeProject",
                    json!({
                        "source": {
                            "kind": "clone",
                            "address": "git@host:acme/harbor.git",
                            "folder": null
                        },
                        "copy": {
                            "name": "harbor",
                            "care": "quick",
                            "workerLocation": "local",
                            "reviewerModel": null,
                            "claudeBuilderModel": "sonnet",
                            "crewAgent": "claude",
                            "finishMode": "land",
                            "shareCards": false,
                            "secondTarget": {
                                "branch": "test",
                                "firstDraft": true,
                                "firstLabel": null,
                                "firstAssignee": null
                            },
                            "tickets": {
                                "organization": "example",
                                "azureProject": "Shop",
                                "sendComments": true
                            },
                            "checks": [{ "command": "cargo test", "minutes": 30 }],
                            "rememberedCommands": ["cargo build"],
                            "directions": ["Small commits"]
                        }
                    }),
                ),
                ("setProjectCare", project("care", json!("quick"))),
                ("setProjectReviewerModel", project("model", json!("gpt"))),
                ("setProjectBuilderModel", project("model", Value::Null)),
                ("setProjectAgent", project("agent", json!("codex"))),
                (
                    "setProjectWorkerLocation",
                    project("workerLocation", json!("local")),
                ),
                (
                    "setProjectFinishMode",
                    project("finishMode", json!("pullRequest")),
                ),
                (
                    "setSecondTarget",
                    json!({
                        "projectId": ID,
                        "branch": "test/integration",
                        "firstDraft": true,
                        "firstLabel": "bug",
                        "firstAssignee": null
                    }),
                ),
                (
                    "setTicketSettings",
                    json!({
                        "projectId": ID,
                        "address": "dev.azure.com/example/Shop",
                        "sendComments": true
                    }),
                ),
                ("setShareCards", project("on", json!(true))),
                ("rememberCommand", project("command", json!("cargo test"))),
                ("forgetCommand", project("command", json!("cargo test"))),
                (
                    "addProjectCheck",
                    json!({ "projectId": ID, "command": "cargo test", "minutes": 30 }),
                ),
                ("setCheckMinutes", json!({ "checkId": ID, "minutes": 5 })),
                (
                    "saveCodeHost",
                    json!({ "kind": "gitLab", "address": "gitlab.com", "token": "secret-1" }),
                ),
                (
                    "addHook",
                    json!({
                        "name": "Team",
                        "projectId": null,
                        "kind": "teams",
                        "events": ["task.started"],
                        "address": "secret-2",
                        "command": null
                    }),
                ),
                ("setHookEnabled", json!({ "hookId": ID, "on": true })),
                (
                    "addServiceKey",
                    json!({ "service": "Azure DevOps", "name": "work", "value": "secret-3" }),
                ),
                (
                    "replaceServiceKey",
                    json!({ "serviceKeyId": ID, "value": "secret-4" }),
                ),
                (
                    "answerWithProof",
                    json!({
                        "answer": { "cardId": ID, "optionId": "land", "note": null },
                        "proof": { "signedAtMs": 1, "signature": "c2lnbmVk" }
                    }),
                ),
                ("letPhoneIn", json!({ "deviceId": ID, "rights": "look" })),
                (
                    "savePushKey",
                    json!({
                        "kind": "apple",
                        "teamId": "TEAM",
                        "keyId": "KEY",
                        "privateKey": "secret-5"
                    }),
                ),
                ("removePushKey", json!({ "pushService": "google" })),
                (
                    "setCrewLimits",
                    json!({ "crewmates": 4, "memoryFloorMb": 2048 }),
                ),
                ("setMergeByItself", project("on", json!(true))),
                (
                    "createReminder",
                    json!({ "projectId": ID, "text": "call them", "remindAtMs": 1 }),
                ),
                ("setTicketWatch", project("on", json!(true))),
            ]
            .map(|(kind, input)| with_input(kind, input)),
        );
        commands
    }

    fn request(command: &Value) -> Value {
        json!({ "id": ID, "deviceId": OTHER, "command": command })
    }

    #[test]
    fn every_command_keeps_its_wire_form_both_ways() {
        for command in commands() {
            let sent = request(&command);
            let read: CoreRequest = serde_json::from_value(sent.clone())
                .unwrap_or_else(|error| panic!("{command}: {error}"));
            assert_eq!(serde_json::to_value(&read).unwrap(), sent);
        }
    }

    #[test]
    fn the_wire_forms_cover_every_command() {
        let schema = schema_for!(CoreCommand).to_value();
        let listed = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|variant| variant["properties"]["kind"]["const"].as_str().unwrap())
            .collect::<BTreeSet<_>>();
        let commands = commands();
        let covered = commands
            .iter()
            .map(|command| command["kind"].as_str().unwrap())
            .collect::<BTreeSet<_>>();
        assert_eq!(covered, listed);
        assert_eq!(commands.len(), covered.len());
    }

    #[test]
    fn a_request_without_its_number_or_device_is_refused() {
        let whole = request(&json!({ "kind": "snapshot" }));
        serde_json::from_value::<CoreRequest>(whole.clone()).unwrap();
        for field in ["id", "deviceId", "command"] {
            let mut part = whole.clone();
            part.as_object_mut().unwrap().remove(field);
            let error = serde_json::from_value::<CoreRequest>(part).unwrap_err();
            assert!(error.to_string().contains(field), "{error}");
        }
    }

    #[test]
    fn a_phone_may_send_only_these_requests() {
        let mut allowed = commands()
            .into_iter()
            .filter_map(|command| {
                let kind = command["kind"].as_str().unwrap().to_owned();
                let command = serde_json::from_value(command).unwrap();
                PhoneRequest::of(&command).map(|class| (kind, class))
            })
            .collect::<Vec<_>>();
        allowed.sort_by(|a, b| a.0.cmp(&b.0));
        let wanted = [
            ("answerCard", PhoneRequest::Acts),
            ("answerWithProof", PhoneRequest::ActsWithProof),
            ("attachmentContent", PhoneRequest::Reads),
            ("conversation", PhoneRequest::Reads),
            ("mergeFileDiff", PhoneRequest::Reads),
            ("mergeFiles", PhoneRequest::Reads),
            ("mergeReview", PhoneRequest::Reads),
            ("snapshot", PhoneRequest::Reads),
            ("steerTask", PhoneRequest::Acts),
            ("submitText", PhoneRequest::Acts),
            ("taskRecord", PhoneRequest::Reads),
        ]
        .map(|(kind, class)| (kind.to_owned(), class));
        assert_eq!(allowed, wanted);
    }

    #[test]
    fn a_google_push_key_keeps_its_wire_form_and_hides_its_secret() {
        let command = json!({
            "kind": "savePushKey",
            "input": { "kind": "google", "serviceAccount": "secret-6" }
        });
        let read: CoreCommand = serde_json::from_value(command.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), command);
        let shown = format!("{read:?}");
        assert!(!shown.contains("secret-6"), "{shown}");
    }

    #[test]
    fn a_printed_request_hides_its_secret() {
        for command in commands() {
            let read: CoreRequest = serde_json::from_value(request(&command)).unwrap();
            let shown = format!("{read:?}");
            assert!(!shown.contains("secret-"), "{shown}");
        }
    }
}

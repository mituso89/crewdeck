use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AddedHook, AgentStatusView, AttachmentContent, Card, CardId, CardSharing, CodeHostView,
    Conversation, CopiesView, DirectMoveAnswer, Direction, Hook, InboxMessage, LeavingProject,
    MergeFileDiff, MergeFiles, MergeReview, MoveResult, MoveView, MovedTasks, PhoneCode,
    PhonesView, PictureSupport, Project, Reminder, Schedule, ServiceKey, SettingsView, SharedCard,
    SignIns, Snapshot, TaskRecord, TaskStartedAgain,
};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CoreReply {
    Done { answer: CoreAnswer },
    AlreadyDone { now: CoreAnswer },
    Unfinished { now: CoreAnswer },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum CoreAnswer {
    Snapshot(Snapshot),
    FirstStart(bool),
    Conversation(Conversation),
    Message(InboxMessage),
    AttachmentContent(AttachmentContent),
    PictureSupport(PictureSupport),
    Card(Card),
    TaskRecord(TaskRecord),
    TaskStarted(TaskStartedAgain),
    MoveView(MoveView),
    MoveResult(MoveResult),
    MovedTasks(MovedTasks),
    DirectMove(DirectMoveAnswer),
    Schedules(Vec<Schedule>),
    Schedule(Schedule),
    Directions(Vec<Direction>),
    MergeReview(Option<MergeReview>),
    MergeFiles(Option<MergeFiles>),
    MergeFileDiff(MergeFileDiff),
    CardSharing(CardSharing),
    CreatingLink(Option<CardId>),
    SharedCard(SharedCard),
    Settings(SettingsView),
    Project(Project),
    LeavingProject(LeavingProject),
    SignIns(SignIns),
    AgentStatuses(Vec<AgentStatusView>),
    AgentStatus(AgentStatusView),
    CheckFolderRemoved(bool),
    CodeHosts(Vec<CodeHostView>),
    Hooks(Vec<Hook>),
    AddedHook(AddedHook),
    ServiceKeys(Vec<ServiceKey>),
    Copies(CopiesView),
    Phones(PhonesView),
    PhoneCode(PhoneCode),
    Reminders(Vec<Reminder>),
}

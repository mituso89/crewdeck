use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AddedHook, AgentStatusView, AttachmentContent, Card, CardId, CardSharing, CodeHostView,
    Conversation, CopiesView, Direction, Hook, InboxMessage, MergeFileDiff, MergeFiles,
    MergeReview, MoveResult, MoveView, MovedTasks, PictureSupport, Schedule, ServiceKey,
    SettingsView, SharedCard, Snapshot, TaskRecord, TaskStartedAgain,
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
    AgentStatuses(Vec<AgentStatusView>),
    AgentStatus(AgentStatusView),
    CheckFolderRemoved(bool),
    CodeHosts(Vec<CodeHostView>),
    Hooks(Vec<Hook>),
    AddedHook(AddedHook),
    ServiceKeys(Vec<ServiceKey>),
    Copies(CopiesView),
}

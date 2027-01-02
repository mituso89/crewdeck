mod answer;
mod attachment;
mod card;
mod change;
mod check;
mod clock;
mod code_host;
mod commit;
mod computer;
mod copies;
mod direct_move;
mod direction;
mod event;
mod hook;
mod ids;
mod inbox;
mod ipc;
mod keyboard;
mod moving;
mod phone;
mod program_env;
mod project;
mod remembered;
mod reminder;
mod request;
mod review;
mod runs_on;
mod schedule;
mod second_target;
mod secret_names;
mod service_key;
mod session;
mod settings;
mod share;
mod task;
mod ticket;
mod update;

pub use answer::{CoreAnswer, CoreReply};
pub use attachment::{
    Attachment, AttachmentContent, AttachmentType, ClipboardPicture, DroppedFiles, FileDrag,
    MAX_ATTACHMENTS, MESSAGE_MAX_BYTES, MESSAGE_TEXT_MAX_BYTES, NewAttachment, PICTURE_MAX_BYTES,
    PictureSupport, TASK_MAX_BYTES, TEXT_MAX_BYTES, attachment_name, attachment_size,
    picture_refusal,
};
pub use card::{Card, CardPurpose, CardShape, DecisionOption};
pub use change::{
    DiffLine, DiffLineKind, FileChange, FileNote, MergeFile, MergeFileDiff, MergeFileRequest,
    MergeFiles, MergeReview,
};
pub use check::{
    AddProjectCheck, CHECK_AGAIN_OPTION, CHECK_MINUTES, CHECK_MINUTES_MAX, CHECKS_PER_PROJECT,
    CheckCommand, CheckCommandError, CheckResult, CheckRun, CheckStanding, ProjectCheck,
    RequiredCheck, RequiredChecks, SetCheckMinutes,
};
pub use clock::{Clock, ManualClock, SystemClock};
pub use code_host::{CodeHost, CodeHostKind, CodeHostToken, CodeHostView, SaveCodeHost};
pub use commit::CommitIntoTarget;
pub use computer::{
    AboutComputer, AddComputer, AddedComputer, Computer, ComputerAgent, ComputerConnection,
    ComputerProblem, ComputerTool, ComputerView, LastView, NoticedCard, OtherComputer,
    OtherConversation, UpdateComputer, UpdateThere, UpdatedComputer,
};
pub use copies::{
    ComputerCopy, CopiesView, CopyHolder, Missed, MissedKind, TakenOver, TakenOverProject,
};
pub use direct_move::{
    ComputerMoveResult, ComputerMoveView, DirectMoveAnswer, DirectMoveStep, MovePlace, MoveRoute,
    MoveTarget, MoveToComputer, MoveWaitsForCopy,
};
pub use direction::{AddDirection, Direction, UpdateDirection};
pub use event::{
    LocalMergeAction, MERGE_REQUEST_CLOSED_REASON, MERGE_REQUEST_MERGED_REASON,
    PULL_REQUEST_CLOSED_REASON, PULL_REQUEST_MERGED_REASON, PullRequestEnd, PullRequestNeed,
    SavedStart, TaskEvent, TaskEventKind, saved_start, unsettled_pull_request_merge,
};
pub use hook::{
    AddHook, AddedHook, Hook, HookCard, HookEvent, HookFailedCheck, HookFinishedTask, HookKind,
    HookMessage, HookPullRequest, HookResult, HookRun, HookTask, HookWaitingCard, SetHookEnabled,
};
pub use ids::{
    AgentSessionId, AttachmentId, CardId, CheckId, CodeHostId, ComputerId, DeviceId, DirectionId,
    HookId, HookMessageId, InboxMessageId, ProjectId, ReminderId, RequestId, ScheduleId,
    ServiceKeyId, TaskId, TicketWriteId, TimerId,
};
pub use inbox::{FiredTimer, InboxMessage, InboxMessageBody, InboxRecipient, Timer};
pub use ipc::{
    AnswerCard, CommandError, Conversation, Exchange, NoticeMark, NotificationsChanged, Snapshot,
    StartupView, SteerTask, StoreChanged, SubmitText, TaskKey, TaskRecord, TaskStartedAgain,
};
pub use keyboard::{KeyBinding, KeyboardView, SetKeyBindings};
pub use moving::{
    FileLeftOut, MovePreview, MoveResult, MoveStart, MoveTask, MoveView, MovedAnswer, MovedFile,
    MovedHere, MovedTask, MovedTasks, MovedTasksProblem, OpenMovedTask, RepoVisibility,
    ThroughGithub, moved_here, unsettled_move,
};
pub use phone::{
    AnswerWithProof, LetPhoneIn, Phone, PhoneCode, PhoneNotifications, PhoneProof, PhoneRights,
    PhonesView, PushService, SavePushKey, WaitingPhone,
};
pub use program_env::{EnvChange, clean_program_env, program_env};
pub use project::{CareLevel, FinishMode, Project, WorkerLocation, project_key};
pub use remembered::{
    AllowAndRemember, CommandRefusal, ProjectCommand, RememberedCommand, check_rememberable,
    command_path_parts,
};
pub use reminder::{CreateReminder, Reminder};
pub use request::{CoreCommand, CoreRequest, PhoneRequest};
pub use review::{
    BuilderModel, Review, ReviewFinding, ReviewRequest, ReviewVerdict, SessionModels,
    builder_model_identity, builder_models, builder_session, built_with_model, can_run_limited,
    is_claude_family_name, latest_review, latest_review_at, latest_review_request,
    names_claude_model, reports_model_each_turn, reviewer_agent, same_model, verified_review_at,
};
pub use runs_on::{
    AddProjectOn, ChangeComputer, ChangedComputer, ComputerSignIns, ComputerSystem, CopiedCheck,
    CopiedSecondTarget, CopiedTickets, LeavingProject, MessageSent, MessageTo, PlaceProject,
    ProjectCopy, ProjectSource, SignInThere, SignIns, WaitingMessage,
};
pub use schedule::{
    CreateSchedule, Schedule, ScheduleError, ScheduleRule, SetSchedulePaused, Weekday, parse_days,
    parse_time,
};
pub use second_target::{
    OPEN_FOR_TESTER_OPTION, SecondTarget, TESTER_CONFIRMED_OPTION, TESTER_PROBLEM_OPTION,
    TaskPullRequest, TaskPullRequestState, UntestedCard, WITHOUT_TESTER_OPTION, first_target,
    second_target_events, untested_cards,
};
pub use secret_names::{ENV_TEMPLATE_NAMES, is_env_file_name, is_package_credential_file_name};
pub use service_key::{
    AddServiceKey, KeyAnswer, KeyLink, KeyRefusal, KeySource, Keys, ReplaceServiceKey, SecretText,
    ServiceKey,
};
pub use session::{AgentKind, AgentSession, SessionRole, SessionState, UNKNOWN_MODEL};
pub use settings::{
    AddProject, AgentModel, AgentModelOption, AgentStatus, AgentStatusView, AppSwitch, KeyState,
    NotificationProblem, RemoveProject, SetAppSwitch, SetAssistantAgent, SetCrewLimits,
    SetFinishMode, SetMergeByItself, SetProjectAgent, SetProjectBuilderModel, SetProjectCare,
    SetProjectReviewerModel, SetReviewerAgent, SetWorkerLocation, SettingsView,
};
pub use share::{CardSharing, SetShareCards, ShareCard, SharePreview, SharedCard};
pub use task::{Task, TaskState, TaskSummary, UnknownVariant};
pub use ticket::{
    ITERATION_OPTION_PREFIX, KEEP_FROM_TICKET_OPTION, SEND_TO_TICKET_OPTION, SetTicketSettings,
    SetTicketWatch, TicketSettings, TicketWriteKind, TicketWriteResult,
};
pub use update::{UpdateBlock, UpdateStep, UpdateView};

pub const AGENT_SESSION_VAR: &str = "CREWDECK_AGENT_SESSION";

#[cfg(feature = "crash-points")]
pub fn crash_point(name: &str) {
    if std::env::var("CREWDECK_CRASH_POINT").as_deref() != Ok(name) {
        return;
    }
    if let Ok(marker) = std::env::var("CREWDECK_CRASH_MARKER") {
        let path = std::path::PathBuf::from(&marker);
        let temporary = path.with_extension("tmp");
        if std::fs::write(&temporary, format!("{}\n", std::process::id())).is_ok() {
            let _ = std::fs::rename(&temporary, &path);
        }
    }
    loop {
        std::thread::park();
    }
}

#[cfg(not(feature = "crash-points"))]
#[inline(always)]
pub fn crash_point(_name: &str) {}

#[must_use]
pub fn keys_stay_in_memory() -> bool {
    std::env::var_os("CREWDECK_TEST_KEYS_IN_MEMORY").is_some()
}

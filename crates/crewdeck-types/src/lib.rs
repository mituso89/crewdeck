mod attachment;
mod card;
mod change;
mod clock;
mod direction;
mod event;
mod ids;
mod inbox;
mod ipc;
mod keyboard;
mod project;
mod remembered;
mod review;
mod schedule;
mod secret_names;
mod session;
mod settings;
mod task;

pub use attachment::{
    Attachment, AttachmentContent, AttachmentType, ClipboardPicture, DroppedFiles, FileDrag,
    MAX_ATTACHMENTS, MESSAGE_MAX_BYTES, MESSAGE_TEXT_MAX_BYTES, NewAttachment, PICTURE_MAX_BYTES,
    PictureSupport, TEXT_MAX_BYTES, attachment_name, attachment_size, picture_refusal,
};
pub use card::{Card, CardPurpose, CardShape, DecisionOption};
pub use change::{
    DiffLine, DiffLineKind, FileChange, FileNote, MergeFile, MergeFileDiff, MergeFileRequest,
    MergeFiles, MergeReview,
};
pub use clock::{Clock, ManualClock, SystemClock};
pub use direction::{AddDirection, Direction, UpdateDirection};
pub use event::{LocalMergeAction, SavedStart, TaskEvent, TaskEventKind, saved_start};
pub use ids::{
    AgentSessionId, AttachmentId, CardId, DirectionId, InboxMessageId, ProjectId, ScheduleId,
    TaskId, TimerId,
};
pub use inbox::{FiredTimer, InboxMessage, InboxMessageBody, InboxRecipient, Timer};
pub use ipc::{
    AnswerCard, CommandError, Conversation, Exchange, NotificationsChanged, Snapshot, StartupView,
    SteerTask, StoreChanged, SubmitText, TaskKey, TaskRecord, TaskStartedAgain,
};
pub use keyboard::{KeyBinding, KeyboardView, SetKeyBindings};
pub use project::{CareLevel, Project, WorkerLocation};
pub use remembered::{
    AllowAndRemember, CommandRefusal, ProjectCommand, RememberedCommand, check_rememberable,
    command_path_parts,
};
pub use review::{
    BuilderModel, Review, ReviewFinding, ReviewRequest, ReviewVerdict, builder_model_identity,
    builder_session, can_run_limited, latest_review, latest_review_at, latest_review_request,
    reports_model_each_turn, reviewer_agent, same_model, verified_review_at,
};
pub use schedule::{
    CreateSchedule, Schedule, ScheduleError, ScheduleRule, SetSchedulePaused, Weekday, parse_days,
    parse_time,
};
pub use secret_names::{ENV_TEMPLATE_NAMES, is_env_file_name, is_package_credential_file_name};
pub use session::{AgentKind, AgentSession, SessionRole, SessionState, UNKNOWN_MODEL};
pub use settings::{
    AddProject, AgentModel, AgentModelOption, AgentStatus, AgentStatusView, AppSwitch, KeyState,
    NotificationProblem, RemoveProject, SetAgentModel, SetAppSwitch, SetAssistantAgent,
    SetProjectAgent, SetProjectCare, SetProjectReviewerModel, SetReviewerAgent, SetWorkerLocation,
    SettingsView,
};
pub use task::{Task, TaskState, UnknownVariant};

pub const AGENT_SESSION_VAR: &str = "CREWDECK_AGENT_SESSION";
pub const CLI_READ_COMMANDS: [&str; 3] = ["tasks", "task", "cards"];
pub const CLI_READ_WITHOUT_VALUE_COMMANDS: [&str; 3] =
    ["crew-agent", "assistant-agent", "reviewer-agent"];
pub const CLI_SCHEDULE_READ_COMMAND: &str = "list";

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

mod card;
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

pub use card::{Card, CardPurpose, CardShape, DecisionOption};
pub use clock::{Clock, ManualClock, SystemClock};
pub use direction::{AddDirection, Direction, UpdateDirection};
pub use event::{LocalMergeAction, SavedStart, TaskEvent, TaskEventKind, saved_start};
pub use ids::{
    AgentSessionId, CardId, DirectionId, InboxMessageId, ProjectId, ScheduleId, TaskId, TimerId,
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
    builder_session, latest_review, latest_review_request, reviewer_agent_for_builder,
    verified_review_at,
};
pub use schedule::{
    CreateSchedule, Schedule, ScheduleError, ScheduleRule, SetSchedulePaused, Weekday, parse_days,
    parse_time,
};
pub use secret_names::{is_env_file_name, is_package_credential_file_name};
pub use session::{AgentKind, AgentSession, SessionRole, SessionState, UNKNOWN_MODEL};
pub use settings::{
    AddProject, AgentModel, AgentModelOption, AgentStatus, AgentStatusView, AppSwitch, KeyState,
    RemoveProject, SetAgentModel, SetAppSwitch, SetProjectAgent, SetProjectCare,
    SetProjectReviewerModel, SetWorkerLocation, SettingsView,
};
pub use task::{Task, TaskState, UnknownVariant};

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

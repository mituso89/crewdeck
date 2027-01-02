#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod agents;
mod attachments;
mod claude_folder;
mod claude_models;
mod cloud;
mod directions;
mod lifecycle;
mod permissions;
mod remembered;
mod reports;
mod spawn;
#[cfg(unix)]
mod start_text;
mod steering;
mod support;
mod taken_over;

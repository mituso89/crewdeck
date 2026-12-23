#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod agents;
mod attachments;
mod cloud;
mod directions;
mod lifecycle;
mod permissions;
mod remembered;
mod reports;
mod spawn;
mod steering;
mod support;

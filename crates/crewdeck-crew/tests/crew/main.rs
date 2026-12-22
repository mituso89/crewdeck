#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod agents;
mod cloud;
mod lifecycle;
mod permissions;
mod reports;
mod spawn;
mod steering;
mod support;

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod lifecycle;
mod permissions;
mod spawn;
mod steering;
mod support;

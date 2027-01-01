#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod attachments;
#[expect(
    dead_code,
    reason = "the forge tests use more of this scripted server than these tests"
)]
#[path = "../../../crewdeck-forge/tests/support/azure.rs"]
mod azure;
#[expect(
    dead_code,
    reason = "the forge tests use more of this scripted server than these tests"
)]
#[path = "../../../crewdeck-forge/tests/support/azure_tickets.rs"]
mod azure_tickets;
mod batch;
mod behavior;
mod checks;
mod directions;
mod finish;
#[expect(
    dead_code,
    reason = "the forge tests use more of this scripted server than these tests"
)]
#[path = "../../../crewdeck-forge/tests/support/gitlab.rs"]
mod gitlab;
mod merge_request;
mod merge_together;
mod pull_request;
mod recovery;
mod review;
mod second_target;
mod support;
mod tickets;

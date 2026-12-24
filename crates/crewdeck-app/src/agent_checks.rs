use crewdeck_acp::{AcpRuntime, AgentProfile, DroppedAgents};
use crewdeck_types::CommandError;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

#[derive(Debug, Default)]
pub struct AgentChecks {
    quit: CancellationToken,
    running: TaskTracker,
    dropped: DroppedAgents,
}

impl AgentChecks {
    pub(crate) fn runtime(&self, profile: AgentProfile) -> AcpRuntime {
        AcpRuntime::new(profile).dropping_agents_into(self.dropped.clone())
    }

    pub async fn unless_quit<T>(&self, check: impl Future<Output = T>) -> Result<T, CommandError> {
        self.running
            .track_future(self.quit.run_until_cancelled(check))
            .await
            .ok_or_else(|| CommandError {
                message: "crewdeck is quitting".to_owned(),
            })
    }

    pub async fn stop(&self) {
        self.quit.cancel();
        self.running.close();
        self.running.wait().await;
        self.dropped.ended().await;
    }
}

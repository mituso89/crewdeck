use std::fmt::Debug;
use std::pin::Pin;
use std::sync::Arc;

use crate::Store;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct StaysHere(pub String);

pub type Leaving<'a> = Pin<Box<dyn Future<Output = Result<(), StaysHere>> + Send + 'a>>;

pub trait ExitGuard: Debug + Send + Sync {
    fn may_leave(&self) -> Leaving<'_>;
    fn before_leaving(&self) -> Leaving<'_>;
}

impl Store {
    pub fn guard_exit(&self, guard: Arc<dyn ExitGuard>) {
        let _ = self.exit.set(guard);
    }

    pub async fn may_leave(&self) -> Result<(), StaysHere> {
        match self.exit.get() {
            Some(guard) => guard.may_leave().await,
            None => Ok(()),
        }
    }

    pub async fn before_leaving(&self) -> Result<(), StaysHere> {
        match self.exit.get() {
            Some(guard) => guard.before_leaving().await,
            None => Ok(()),
        }
    }
}

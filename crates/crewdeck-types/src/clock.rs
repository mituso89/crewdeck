use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;

const MAX_SYSTEM_SLEEP_STEP_MS: i64 = 1_000;

pub trait Clock: fmt::Debug + Send + Sync {
    fn now_ms(&self) -> i64;
    fn sleep_until(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        epoch_ms()
    }

    fn sleep_until(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            loop {
                let remaining = at_ms.saturating_sub(epoch_ms());
                if remaining <= 0 {
                    break;
                }
                let step = u64::try_from(remaining.min(MAX_SYSTEM_SLEEP_STEP_MS)).unwrap_or(0);
                tokio::time::sleep(Duration::from_millis(step)).await;
            }
        })
    }
}

#[derive(Clone)]
pub struct ManualClock {
    state: Arc<ManualClockState>,
}

struct ManualClockState {
    now_ms: AtomicI64,
    version: AtomicU64,
    wake: watch::Sender<u64>,
}

impl ManualClock {
    #[must_use]
    pub fn new(start_at_ms: i64) -> Self {
        let (wake, _) = watch::channel(0);
        Self {
            state: Arc::new(ManualClockState {
                now_ms: AtomicI64::new(start_at_ms),
                version: AtomicU64::new(0),
                wake,
            }),
        }
    }

    #[must_use]
    pub fn now_ms(&self) -> i64 {
        self.state.now_ms.load(Ordering::SeqCst)
    }

    pub fn advance_to(&self, at_ms: i64) {
        let mut current = self.now_ms();
        loop {
            assert!(
                at_ms >= current,
                "manual clock cannot move backwards from {current} to {at_ms}"
            );
            match self.state.now_ms.compare_exchange(
                current,
                at_ms,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
        let version = self.state.version.fetch_add(1, Ordering::SeqCst) + 1;
        self.state.wake.send_replace(version);
    }
}

impl fmt::Debug for ManualClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManualClock")
            .field("now_ms", &self.now_ms())
            .finish()
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now_ms()
    }

    fn sleep_until(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let clock = self.clone();
        Box::pin(async move {
            let mut wake = clock.state.wake.subscribe();
            while clock.now_ms() < at_ms {
                if wake.changed().await.is_err() {
                    break;
                }
            }
        })
    }
}

fn epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

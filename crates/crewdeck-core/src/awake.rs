mod system;

use std::fmt::Display;
use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;

use crewdeck_store::Store;

pub use system::SystemAwake;

use crate::read;

const POWER_CHECK: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    External,
    Battery,
    Unknown,
}

pub trait AwakeSystem {
    type Hold;
    type Error: Display;

    fn power(&self) -> Power;
    fn hold(&self) -> Result<Self::Hold, Self::Error>;
}

enum Order {
    Working(bool),
    Stop,
}

#[derive(Clone)]
pub struct AwakeKeeper {
    orders: Sender<Order>,
}

impl AwakeKeeper {
    pub fn start<S>(system: S) -> std::io::Result<Self>
    where
        S: AwakeSystem + Send + 'static,
    {
        Self::start_with_check(system, POWER_CHECK)
    }

    pub fn start_with_check<S>(system: S, power_check: Duration) -> std::io::Result<Self>
    where
        S: AwakeSystem + Send + 'static,
    {
        let (orders, received) = channel();
        thread::Builder::new()
            .name("crewdeck-awake".to_owned())
            .spawn(move || keep(&system, &received, power_check))?;
        Ok(Self { orders })
    }

    pub fn set_working(&self, working: bool) {
        let _ = self.orders.send(Order::Working(working));
    }

    pub fn stop(&self) {
        let _ = self.orders.send(Order::Stop);
    }
}

fn should_hold(working: bool, power: impl FnOnce() -> Power) -> bool {
    working && power() == Power::External
}

fn keep<S: AwakeSystem>(system: &S, orders: &Receiver<Order>, power_check: Duration) {
    let mut working = false;
    let mut hold = None;
    let mut last_error = None;
    loop {
        let order = if working {
            orders.recv_timeout(power_check)
        } else {
            orders.recv().map_err(RecvTimeoutError::from)
        };
        match order {
            Ok(Order::Working(now)) => working = now,
            Err(RecvTimeoutError::Timeout) => {}
            Ok(Order::Stop) | Err(RecvTimeoutError::Disconnected) => return,
        }
        if !should_hold(working, || system.power()) {
            hold = None;
            continue;
        }
        if hold.is_some() {
            continue;
        }
        match system.hold() {
            Ok(held) => {
                hold = Some(held);
                last_error = None;
            }
            Err(error) => {
                let error = error.to_string();
                if last_error.as_ref() != Some(&error) {
                    let _ = writeln!(
                        std::io::stderr(),
                        "crewdeck: the computer could not be kept awake: {error}"
                    );
                }
                last_error = Some(error);
            }
        }
    }
}

pub async fn watch_work(store: Arc<Store>, keeper: AwakeKeeper) {
    let mut changes = store.subscribe_changes();
    let since_ms = store.opened_at_ms();
    let mut last = false;
    loop {
        let working = read(&store, move |reader| {
            Ok(reader.settings()?.stay_awake && reader.local_crewmates_working(since_ms)?)
        })
        .await
        .unwrap_or_else(|error| {
            let _ = writeln!(
                std::io::stderr(),
                "crewdeck: could not read whether a crewmate is working: {}",
                error.message
            );
            false
        });
        if working != last {
            keeper.set_working(working);
            last = working;
        }
        if changes.changed().await.is_err() || store.is_closed() {
            keeper.set_working(false);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Power, should_hold};

    #[test]
    fn the_computer_is_held_awake_only_for_work_on_external_power() {
        for (working, power, held) in [
            (true, Power::External, true),
            (true, Power::Battery, false),
            (true, Power::Unknown, false),
            (false, Power::External, false),
        ] {
            assert_eq!(should_hold(working, || power), held, "{working} {power:?}");
        }
    }
}

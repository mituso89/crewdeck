mod others;
mod system;
mod wsl;

use std::sync::Arc;
use std::time::Duration;

use crewdeck_core::{command_error, read};
use crewdeck_store::{Store, WaitingCard};
use crewdeck_types::{CardPurpose, CommandError, NotificationProblem};
use tokio::sync::watch;

pub use others::OtherCardWatch;
pub use system::SystemNotices;
pub use wsl::WslNotices;

const TITLE_MAX_CHARS: usize = 80;
const CHECK_TIMEOUT: Duration = Duration::from_secs(1);
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

#[derive(Debug, thiserror::Error)]
#[error("{detail}")]
pub struct NoticeError {
    pub problem: NotificationProblem,
    pub detail: String,
}

impl NoticeError {
    pub fn no_service(detail: &impl ToString) -> Self {
        Self {
            problem: NotificationProblem::NoService,
            detail: detail.to_string(),
        }
    }
}

pub trait NoticeService: Send + Sync {
    fn check(&self) -> Option<Result<(), NoticeError>>;
    fn show(&self, notice: &Notice) -> Result<(), NoticeError>;

    fn check_limit(&self) -> Duration {
        CHECK_TIMEOUT
    }

    fn show_limit(&self) -> Duration {
        SEND_TIMEOUT
    }
}

#[must_use]
pub fn system_notices(inside_wsl: bool) -> Arc<dyn NoticeService> {
    if inside_wsl {
        Arc::new(WslNotices::<SystemNotices>::new(Default::default()))
    } else {
        Arc::<SystemNotices>::default()
    }
}

pub struct Notices {
    service: Arc<dyn NoticeService>,
    problem: watch::Sender<Option<NotificationProblem>>,
}

impl Notices {
    pub fn new(service: Arc<dyn NoticeService>) -> Self {
        Self {
            service,
            problem: watch::Sender::new(None),
        }
    }

    #[must_use]
    pub fn problem(&self) -> Option<NotificationProblem> {
        *self.problem.borrow()
    }

    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<Option<NotificationProblem>> {
        self.problem.subscribe()
    }

    pub async fn check(&self) {
        match self
            .call(self.service.check_limit(), |service| service.check())
            .await
        {
            Ok(Some(result)) => {
                self.record("the notification service could not be reached", result);
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!("crewdeck: the notification service check did not finish: {error}");
            }
        }
    }

    async fn show(&self, notice: Notice) {
        let result = self
            .call(self.service.show_limit(), move |service| {
                service.show(&notice)
            })
            .await
            .and_then(|sent| sent);
        self.record("a notification could not be shown", result);
    }

    async fn call<T, F>(&self, limit: Duration, call: F) -> Result<T, NoticeError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn NoticeService) -> T + Send + 'static,
    {
        let service = Arc::clone(&self.service);
        let running = tokio::task::spawn_blocking(move || call(service.as_ref()));
        tokio::time::timeout(limit, running)
            .await
            .map_err(|error| NoticeError::no_service(&error))?
            .map_err(|error| NoticeError::no_service(&error))
    }

    fn record(&self, failure: &str, result: Result<(), NoticeError>) {
        let found = result.as_ref().err().map(|error| error.problem);
        self.problem
            .send_if_modified(|problem| std::mem::replace(problem, found) != found);
        if let Err(error) = result {
            eprintln!("crewdeck: {failure}: {error}");
        }
    }
}

#[must_use]
pub fn notices_for(cards: &[WaitingCard], switched_on: bool, in_front: bool) -> Vec<Notice> {
    if !switched_on || in_front {
        return Vec::new();
    }
    cards.iter().map(|card| notice(card, None)).collect()
}

fn notice(card: &WaitingCard, computer: Option<&str>) -> Notice {
    let kind = match card.purpose {
        CardPurpose::Permission => "Permission needed",
        CardPurpose::Merge => "Merge decision needed",
        CardPurpose::Decision | CardPurpose::Note => "Decision needed",
    };
    Notice {
        title: match computer {
            Some(name) => format!(
                "{} on {name}: {}",
                short_title(&card.task_key),
                short_title(&card.title)
            ),
            None => format!("{}: {}", card.task_key, short_title(&card.title)),
        },
        body: kind.to_owned(),
    }
}

fn short_title(title: &str) -> String {
    let printable: String = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    if printable.chars().count() <= TITLE_MAX_CHARS {
        return printable;
    }
    let mut short: String = printable.chars().take(TITLE_MAX_CHARS - 3).collect();
    short.truncate(short.trim_end().len());
    short.push_str("...");
    short
}

async fn is_in_front<F>(in_front: &Arc<F>) -> Result<bool, CommandError>
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    let in_front = Arc::clone(in_front);
    tokio::task::spawn_blocking(move || in_front())
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })
}

pub struct CardWatch {
    changes: watch::Receiver<u64>,
    store: Arc<Store>,
    notices: Arc<Notices>,
}

impl CardWatch {
    pub async fn start(store: Arc<Store>, notices: Arc<Notices>) -> Self {
        let changes = store.subscribe_cards();
        if let Err(error) = store.writer().take_unnoticed_cards().await {
            eprintln!("crewdeck: the waiting cards could not be marked as seen: {error}");
        }
        Self {
            changes,
            store,
            notices,
        }
    }

    pub async fn run<F>(mut self, in_front: F)
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        let in_front = Arc::new(in_front);
        loop {
            if self.changes.changed().await.is_err() || self.store.is_closed() {
                return;
            }
            if let Err(error) = self.notify_new_cards(&in_front).await {
                eprintln!(
                    "crewdeck: new cards could not be checked for a notification: {}",
                    error.message
                );
            }
        }
    }

    async fn notify_new_cards<F>(&self, in_front: &Arc<F>) -> Result<(), CommandError>
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        let (new_cards, switched_on) = read(&self.store, |reader| {
            Ok((
                !reader.unnoticed_cards()?.is_empty(),
                reader.settings()?.notify_cards,
            ))
        })
        .await?;
        if !new_cards {
            return Ok(());
        }
        let in_front = is_in_front(in_front).await?;
        let cards = self
            .store
            .writer()
            .take_unnoticed_cards()
            .await
            .map_err(|error| command_error(&error))?;
        for notice in notices_for(&cards, switched_on, in_front) {
            self.notices.show(notice).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(purpose: CardPurpose, title: &str) -> WaitingCard {
        WaitingCard {
            purpose,
            task_key: "HA-3".to_owned(),
            title: title.to_owned(),
        }
    }

    #[test]
    fn a_card_is_notified_only_when_switched_on_and_not_in_front() {
        let cards = [card(CardPurpose::Decision, "Which database?")];
        assert_eq!(notices_for(&cards, true, false).len(), 1);
        assert!(notices_for(&cards, true, true).is_empty());
        assert!(notices_for(&cards, false, false).is_empty());
        assert!(notices_for(&cards, false, true).is_empty());
    }

    #[test]
    fn a_notice_names_the_kind_the_task_and_the_title() {
        for (purpose, body) in [
            (CardPurpose::Permission, "Permission needed"),
            (CardPurpose::Merge, "Merge decision needed"),
            (CardPurpose::Decision, "Decision needed"),
        ] {
            assert_eq!(
                notices_for(&[card(purpose, "Run a shell command")], true, false),
                [Notice {
                    title: "HA-3: Run a shell command".to_owned(),
                    body: body.to_owned(),
                }]
            );
        }
    }

    #[test]
    fn a_long_title_is_cut_to_one_short_line() {
        let title = short_title(&format!("Pick\n one\u{7} {}", "word ".repeat(40)));
        assert!(title.starts_with("Pick one word word"), "{title}");
        assert!(title.ends_with("..."), "{title}");
        assert!(title.chars().count() <= TITLE_MAX_CHARS, "{title}");
    }
}

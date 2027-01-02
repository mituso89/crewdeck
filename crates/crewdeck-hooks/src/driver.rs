use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crewdeck_store::{DueHookRun, HOOK_TRIES, HookOutcome, NewHookRun, Reader, Store};
use crewdeck_types::{Hook, HookId, HookKind, HookMessage, HookMessageId, KeySource, TaskId};
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};

use crate::script::{failure, run_script, with_last_line};
use crate::story::Story;
use crate::webhook::{Delivery, Sender};
use crate::{Folders, MessageForm, SigningKey, check_command, signing_key_link};

const EVENTS_AT_ONCE: i64 = 200;
const DRIVER_RETRY_MS: i64 = 1_000;
const LOOK_AGAIN_MS: i64 = 5_000;
const TRY_AGAIN_AFTER_MS: [i64; 2] = [60_000, 600_000];
const SCRIPT_OUTPUT_BYTES: usize = 4 * 1024;

pub struct HookDriver {
    shutdown: Arc<Notify>,
    handle: Option<JoinHandle<()>>,
}

impl HookDriver {
    pub async fn shutdown(mut self) {
        self.shutdown.notify_one();
        if let Some(handle) = self.handle.take()
            && let Err(error) = handle.await
        {
            tracing::warn!(%error, "the hook driver stopped with an error");
        }
    }
}

impl Drop for HookDriver {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

pub fn start_hooks(store: Arc<Store>, keys: Arc<dyn KeySource>, data_dir: &Path) -> HookDriver {
    let shutdown = Arc::new(Notify::new());
    let hooks = Hooks {
        store,
        keys,
        data_dir: data_dir.to_path_buf(),
    };
    let handle = tokio::spawn(hook_loop(hooks, Arc::clone(&shutdown)));
    HookDriver {
        shutdown,
        handle: Some(handle),
    }
}

#[derive(Clone)]
struct Hooks {
    store: Arc<Store>,
    keys: Arc<dyn KeySource>,
    data_dir: PathBuf,
}

async fn hook_loop(hooks: Hooks, shutdown: Arc<Notify>) {
    let clock = hooks.store.clock();
    let mut changes = hooks.store.subscribe_changes();
    let mut running = JoinSet::new();
    let mut busy = HashSet::new();
    let mut recovered = false;
    loop {
        changes.borrow_and_update();
        let step = async {
            if !recovered {
                hooks.store.writer().recover_hook_runs().await?;
                recovered = true;
            }
            hooks.queue_new_events().await?;
            if hooks.store.may_leave().await.is_err() {
                return Ok(Some(clock.now_ms().saturating_add(LOOK_AGAIN_MS)));
            }
            hooks.start_due_runs(&mut running, &mut busy).await
        };
        let wake_at_ms = tokio::select! {
            step = step => match step {
                Ok(wake_at_ms) => wake_at_ms,
                Err(_) if hooks.store.is_closed() => break,
                Err(error) => {
                    tracing::warn!(%error, "hooks could not be handled, trying again");
                    Some(clock.now_ms().saturating_add(DRIVER_RETRY_MS))
                }
            },
            () = shutdown.notified() => break,
        };
        let sleep = async {
            match wake_at_ms {
                Some(wake_at_ms) => clock.sleep_until(wake_at_ms).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = sleep => {}
            changed = changes.changed() => if changed.is_err() {
                break;
            },
            Some(ended) = running.join_next_with_id() => match ended {
                Ok((_, hook_id)) => {
                    busy.remove(&hook_id);
                }
                Err(error) => {
                    tracing::warn!(%error, "a hook ended with an error");
                    busy.clear();
                }
            },
            () = shutdown.notified() => break,
        }
    }
    running.shutdown().await;
}

impl Hooks {
    async fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Reader) -> crewdeck_store::Result<T> + Send + 'static,
    ) -> crewdeck_store::Result<T> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || query(&store.reader()?))
            .await
            .map_err(|error| crewdeck_store::Error::Invalid(error.to_string()))?
    }

    async fn queue_new_events(&self) -> crewdeck_store::Result<()> {
        loop {
            let found = self
                .read(|reader| new_runs(reader)?.collect::<crewdeck_store::Result<Vec<_>>>())
                .await?;
            if found.is_empty() {
                return Ok(());
            }
            for new in found {
                self.store
                    .writer()
                    .queue_hook_runs(new.hook_id, new.after, new.through, new.runs)
                    .await?;
            }
        }
    }

    async fn start_due_runs(
        &self,
        running: &mut JoinSet<HookId>,
        busy: &mut HashSet<HookId>,
    ) -> crewdeck_store::Result<Option<i64>> {
        let now = self.store.clock().now_ms();
        let (due, next) = self
            .read(move |reader| Ok((reader.due_hook_runs(now)?, reader.next_hook_try_at_ms(now)?)))
            .await?;
        for run in due {
            if busy.insert(run.hook.id) {
                let hooks = self.clone();
                running.spawn(async move {
                    let hook_id = run.hook.id;
                    hooks.carry_out(run).await;
                    hook_id
                });
            }
        }
        Ok(next)
    }

    async fn carry_out(&self, run: DueHookRun) {
        let writer = self.store.writer();
        let run_id = run.id;
        let started = self
            .until_saved(run_id, || writer.start_hook_run(run_id))
            .await;
        let Some(Some(tries)) = started else {
            return;
        };
        let repeats = !run.hook.kind.runs_a_program();
        let outcome = match self.deliver(run).await {
            Ok(()) => HookOutcome::Succeeded,
            Err(detail) => match self.next_try_at_ms(tries).filter(|_| repeats) {
                Some(at_ms) => HookOutcome::TryAgain { at_ms, detail },
                None => HookOutcome::Failed { detail },
            },
        };
        self.until_saved(run_id, || writer.finish_hook_run(run_id, outcome.clone()))
            .await;
    }

    async fn until_saved<T, W>(&self, run_id: HookMessageId, write: impl Fn() -> W) -> Option<T>
    where
        W: Future<Output = crewdeck_store::Result<T>>,
    {
        let clock = self.store.clock();
        loop {
            match write().await {
                Ok(saved) => return Some(saved),
                Err(_) if self.store.is_closed() => return None,
                Err(error) => {
                    tracing::warn!(%error, %run_id, "a hook run could not be saved, trying again");
                }
            }
            let again_at_ms = clock.now_ms().saturating_add(DRIVER_RETRY_MS);
            clock.sleep_until(again_at_ms).await;
        }
    }

    fn next_try_at_ms(&self, tries: u32) -> Option<i64> {
        if tries >= HOOK_TRIES {
            return None;
        }
        let wait = usize::try_from(tries)
            .ok()
            .and_then(|tries| TRY_AGAIN_AFTER_MS.get(tries.checked_sub(1)?))?;
        Some(self.store.clock().now_ms().saturating_add(*wait))
    }

    async fn deliver(&self, run: DueHookRun) -> Result<(), String> {
        let DueHookRun {
            id,
            hook,
            task_id,
            event,
            event_seq,
        } = run;
        let data_dir = self.data_dir.clone();
        let command = hook.command.clone();
        let prepared = self
            .read(move |reader| {
                let folders = Folders::read(reader, &data_dir)?;
                let refused = command.and_then(|command| check_command(&command, &folders).err());
                let message = Story::read(reader, task_id)?
                    .map(|story| story.message(event_seq, event, &folders));
                Ok((folders, refused, message))
            })
            .await
            .map_err(|error| error.to_string())?;
        let (folders, refused, message) = prepared;
        if let Some(error) = refused {
            return Err(error.to_string());
        }
        let message = message
            .transpose()
            .map_err(|error| error.to_string())?
            .flatten()
            .ok_or("the task or its project is no longer in crewdeck")?;
        if let Some(command) = &hook.command {
            return script(command, task_id, &message, &folders).await;
        }
        let address = hook.key.ok_or("the hook has no address")?;
        let form = match hook.kind {
            HookKind::Slack => MessageForm::Slack,
            HookKind::Teams => MessageForm::Teams,
            HookKind::Webhook | HookKind::Script | HookKind::BeforeStart => MessageForm::Json,
        };
        let body = form.body(&message).map_err(|error| error.to_string())?;
        let headers = if hook.kind == HookKind::Webhook {
            let link = signing_key_link(&address);
            let key = self.keys.key(&link).await;
            let key = key.map_err(|error| error.to_string())?;
            let sent_at_s = self.store.clock().now_ms().div_euclid(1_000);
            let signed = SigningKey::parse(&key).and_then(|key| key.sign(id, sent_at_s, &body));
            Some(signed.map_err(|error| error.to_string())?)
        } else {
            None
        };
        let secret = self.keys.key(&address).await;
        let delivery = Delivery {
            address: secret.map_err(|error| error.to_string())?,
            headers,
            body,
        };
        let sender = Sender::new().map_err(|error| error.to_string())?;
        sender.send(delivery).await
    }
}

async fn script(
    command: &[String],
    task_id: TaskId,
    message: &HookMessage,
    folders: &Folders,
) -> Result<(), String> {
    let body = MessageForm::Json
        .body(message)
        .map_err(|error| error.to_string())?;
    let finished = run_script(command, task_id, &body, SCRIPT_OUTPUT_BYTES).await?;
    match failure(&finished) {
        None => Ok(()),
        Some(reason) => Err(with_last_line(reason, &finished, folders)),
    }
}

struct NewRuns {
    hook_id: HookId,
    after: i64,
    through: i64,
    runs: Vec<NewHookRun>,
}

fn new_runs(
    reader: &Reader,
) -> crewdeck_store::Result<impl Iterator<Item = crewdeck_store::Result<NewRuns>>> {
    let behind = reader.hooks_behind()?;
    Ok(behind
        .into_iter()
        .filter_map(|(hook, after)| new_runs_of(reader, &hook, after).transpose()))
}

fn new_runs_of(
    reader: &Reader,
    hook: &Hook,
    after: i64,
) -> crewdeck_store::Result<Option<NewRuns>> {
    let events = reader.events_after(after, EVENTS_AT_ONCE)?;
    let Some(through) = events.last().map(|event| event.seq) else {
        return Ok(None);
    };
    let mut stories: HashMap<TaskId, Option<Story>> = HashMap::new();
    let mut runs = Vec::new();
    for event in events {
        let Some(task_id) = event.task_id else {
            continue;
        };
        let story = match stories.entry(task_id) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(place) => place.insert(Story::read(reader, task_id)?),
        };
        let Some(story) = story else {
            continue;
        };
        if hook.project_id.is_some_and(|id| id != story.project.id) {
            continue;
        }
        runs.extend(
            story
                .hook_events(event.seq)
                .into_iter()
                .filter(|happened| hook.events.contains(happened))
                .map(|happened| NewHookRun {
                    task_id,
                    event: happened,
                    event_seq: event.seq,
                }),
        );
    }
    Ok(Some(NewRuns {
        hook_id: hook.id,
        after,
        through,
        runs,
    }))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use crewdeck_store::{NewHook, Store};
    use crewdeck_types::{
        CardShape, DecisionOption, HookEvent, HookKind, KeyAnswer, KeyLink, KeyRefusal, KeySource,
        TaskId,
    };

    use super::{Hooks, new_runs};

    struct NoKeys;

    impl KeySource for NoKeys {
        fn key<'a>(&'a self, link: &'a KeyLink) -> KeyAnswer<'a> {
            Box::pin(async move { Err(KeyRefusal::Missing(link.clone())) })
        }
    }

    async fn ask(store: &Store, task_id: TaskId) {
        let shape = CardShape::Decision {
            options: vec![DecisionOption {
                id: "yes".to_owned(),
                label: "Yes".to_owned(),
                recommended: false,
            }],
            answer: None,
            expired_at_ms: None,
        };
        let writer = store.writer();
        writer
            .emit_card(task_id, "Keep it?", "body", shape)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_event_saved_between_the_reads_of_two_hooks_is_queued_once_for_both() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
        let writer = store.writer();
        let project = writer.create_project("harbor", "/harbor").await.unwrap();
        let task = writer.create_task(project.id, "work", "").await.unwrap();
        for name in ["first", "second"] {
            let new = NewHook {
                name: name.to_owned(),
                project_id: None,
                kind: HookKind::Script,
                events: vec![HookEvent::CardWaiting],
                command: Some(vec!["/no/such".to_owned()]),
                key: None,
            };
            writer.add_hook(new).await.unwrap();
        }

        ask(&store, task.id).await;
        let reader = store.reader().unwrap();
        let mut reads = new_runs(&reader).unwrap();
        let first = reads.next().unwrap().unwrap();
        ask(&store, task.id).await;
        let second = reads.next().unwrap().unwrap();
        assert!(first.through < second.through);
        for new in [first, second] {
            writer
                .queue_hook_runs(new.hook_id, new.after, new.through, new.runs)
                .await
                .unwrap();
        }
        let hooks = Hooks {
            store: Arc::clone(&store),
            keys: Arc::new(NoKeys),
            data_dir: PathBuf::new(),
        };
        hooks.queue_new_events().await.unwrap();

        assert!(reader.hooks_behind().unwrap().is_empty());
        let queued = reader.hooks(100).unwrap();
        let queued = queued
            .iter()
            .map(|hook| (hook.name.as_str(), hook.runs.len()))
            .collect::<Vec<_>>();
        assert_eq!(queued, [("first", 2), ("second", 2)]);
    }
}

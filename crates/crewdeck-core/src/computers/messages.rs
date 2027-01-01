use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_store::{Reader, Store};
use crewdeck_types::{
    CommandError, ComputerId, CoreCommand, CoreReply, DeviceId, MessageSent, NewAttachment,
    ProjectId, RequestId, SubmitText, WaitingMessage,
};
use tokio::sync::watch;

use super::locked;
use super::place::{AskProblem, Place};
use crate::{attachment_file, command_error, read};

const TRY_AGAIN_EVERY: Duration = Duration::from_secs(60);

pub(super) struct Messages {
    store: Arc<Store>,
    device_id: DeviceId,
    may_have_arrived: Mutex<HashSet<RequestId>>,
    added: watch::Sender<u64>,
    changed: watch::Sender<u64>,
}

fn unfinished(name: &str) -> String {
    format!(
        "crewdeck on {name} stopped while it took this message. Look there first. If the message is missing, cancel this one and write it again."
    )
}

impl Messages {
    pub fn new(store: Arc<Store>, device_id: DeviceId) -> Self {
        Self {
            store,
            device_id,
            may_have_arrived: Mutex::default(),
            added: watch::Sender::new(0),
            changed: watch::Sender::new(0),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn tell(&self) {
        self.changed.send_modify(|times| *times += 1);
    }

    fn mark_may_have_arrived(&self, id: RequestId) {
        locked(&self.may_have_arrived).insert(id);
        self.tell();
    }

    pub async fn list(&self) -> Result<Vec<WaitingMessage>, CommandError> {
        let mut waiting = read(&self.store, Reader::waiting_messages).await?;
        let may_have_arrived = locked(&self.may_have_arrived);
        for message in &mut waiting {
            message.may_have_arrived = may_have_arrived.contains(&message.id);
        }
        Ok(waiting)
    }

    pub async fn count_for(
        &self,
        computer: ComputerId,
        project: ProjectId,
    ) -> Result<usize, CommandError> {
        let waiting = self.list().await?;
        Ok(waiting
            .iter()
            .filter(|message| message.computer_id == computer && message.project_id == project)
            .count())
    }

    pub async fn send(
        &self,
        place: &Place,
        message: SubmitText,
    ) -> Result<MessageSent, CommandError> {
        let _turn = place.sending.lock().await;
        let id = RequestId::new();
        if place.is_live() && self.next(place.computer.id).await?.is_none() {
            let command = CoreCommand::SubmitText(message.clone());
            match place.ask(self.device_id, id, command).await {
                Ok(CoreReply::Done { .. } | CoreReply::AlreadyDone { .. }) => {
                    return Ok(MessageSent::Arrived);
                }
                Ok(CoreReply::Unfinished { .. }) => {
                    return Err(CommandError {
                        message: unfinished(&place.computer.name),
                    });
                }
                Err(AskProblem::Refused(error)) => return Err(error),
                Err(AskProblem::OutOfReach(_)) => {}
                Err(AskProblem::NoAnswer(_)) => self.mark_may_have_arrived(id),
            }
        }
        self.keep(place.computer.id, id, message).await?;
        Ok(MessageSent::Waits)
    }

    async fn keep(
        &self,
        computer: ComputerId,
        id: RequestId,
        message: SubmitText,
    ) -> Result<(), CommandError> {
        let files = message
            .attachments
            .into_iter()
            .map(attachment_file)
            .collect::<Result<Vec<_>, _>>()?;
        let text = message.text.trim().to_owned();
        self.store
            .writer()
            .keep_waiting_message(id, computer, message.project_id, text, files)
            .await
            .map_err(|error| command_error(&error))?;
        self.added.send_modify(|times| *times += 1);
        self.tell();
        Ok(())
    }

    async fn next(&self, computer: ComputerId) -> Result<Option<WaitingMessage>, CommandError> {
        let waiting = self.list().await?;
        Ok(waiting
            .into_iter()
            .find(|message| message.computer_id == computer && message.problem.is_none()))
    }

    pub async fn cancel(&self, place: &Place, id: RequestId) -> Result<(), CommandError> {
        let _turn = place.sending.lock().await;
        let was_waiting = self.remove(id).await?;
        if was_waiting {
            Ok(())
        } else {
            Err(CommandError {
                message: format!(
                    "This message does not wait any more. It was sent to {}.",
                    place.computer.name
                ),
            })
        }
    }

    async fn remove(&self, id: RequestId) -> Result<bool, CommandError> {
        let removed = self.store.writer().remove_waiting_message(id).await;
        let removed = removed.map_err(|error| command_error(&error))?;
        locked(&self.may_have_arrived).remove(&id);
        self.tell();
        Ok(removed)
    }

    async fn stop(&self, id: RequestId, problem: String) -> Result<(), CommandError> {
        let writer = self.store.writer();
        let stopped = writer.stop_waiting_message(id, problem).await;
        stopped.map_err(|error| command_error(&error))?;
        self.tell();
        Ok(())
    }

    pub async fn deliver_when_in_reach(
        self: Arc<Self>,
        place: Arc<Place>,
        mut views: watch::Receiver<u64>,
    ) {
        let mut added = self.added.subscribe();
        loop {
            views.borrow_and_update();
            added.borrow_and_update();
            if let Err(error) = self.deliver(&place).await {
                eprintln!(
                    "crewdeck: the messages that wait for {} could not be sent: {}",
                    place.computer.name, error.message
                );
            }
            tokio::select! {
                changed = views.changed() => if changed.is_err() { return },
                changed = added.changed() => if changed.is_err() { return },
                () = tokio::time::sleep(TRY_AGAIN_EVERY) => {}
            }
        }
    }

    async fn deliver(&self, place: &Place) -> Result<(), CommandError> {
        while place.is_live() {
            let _turn = place.sending.lock().await;
            let Some(message) = self.next(place.computer.id).await? else {
                return Ok(());
            };
            let id = message.id;
            let files = read(&self.store, move |reader| reader.waiting_message_files(id)).await?;
            let command = CoreCommand::SubmitText(SubmitText {
                project_id: message.project_id,
                text: message.text,
                attachments: files
                    .into_iter()
                    .map(|file| NewAttachment {
                        name: file.name,
                        base64: BASE64.encode(file.content),
                    })
                    .collect(),
            });
            match place.ask(self.device_id, id, command).await {
                Ok(CoreReply::Done { .. } | CoreReply::AlreadyDone { .. }) => {
                    self.remove(id).await?;
                }
                Ok(CoreReply::Unfinished { .. }) => {
                    self.stop(id, unfinished(&place.computer.name)).await?;
                }
                Err(AskProblem::Refused(error)) => self.stop(id, error.message).await?,
                Err(AskProblem::OutOfReach(_)) => return Ok(()),
                Err(AskProblem::NoAnswer(_)) => {
                    self.mark_may_have_arrived(id);
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crewdeck_store::{Reader, Store};
use crewdeck_types::{
    CommandError, ComputerId, CoreCommand, CoreReply, DeviceId, MessageSent, NewAttachment,
    ProjectId, RequestId, SubmitText, WaitingMessage,
};
use tokio::sync::{MutexGuard, watch};

use super::locked;
use super::place::{AskProblem, Place};
use crate::copies::CopySource;
use crate::{attachment_file, command_error, read};

const TRY_AGAIN_EVERY: Duration = Duration::from_secs(60);

pub(super) struct Messages {
    store: Arc<Store>,
    copies: Arc<CopySource>,
    device_id: DeviceId,
    answer_wait: Duration,
    may_have_arrived: Mutex<HashMap<RequestId, ComputerId>>,
    added: watch::Sender<u64>,
    changed: watch::Sender<u64>,
}

fn unfinished(name: &str) -> String {
    format!(
        "crewdeck on {name} stopped while it took this message. Look there first. If the message is missing, cancel this one and write it again."
    )
}

impl Messages {
    pub fn new(
        store: Arc<Store>,
        copies: Arc<CopySource>,
        device_id: DeviceId,
        answer_wait: Duration,
    ) -> Self {
        Self {
            store,
            copies,
            device_id,
            answer_wait,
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

    fn mark_may_have_arrived(&self, computer: ComputerId, id: RequestId) {
        locked(&self.may_have_arrived).insert(id, computer);
        self.tell();
    }

    pub fn forget(&self, computer: ComputerId) {
        locked(&self.may_have_arrived).retain(|_, sent_to| *sent_to != computer);
        self.tell();
    }

    async fn refuse_when_stopped(&self, place: &Place) -> Result<MutexGuard<'_, ()>, CommandError> {
        let stopping = self.copies.hold_stopping().await;
        if place.taken.is_none() {
            self.copies.refuse_when_stopped()?;
        }
        Ok(stopping)
    }

    async fn ask(
        &self,
        place: &Place,
        id: RequestId,
        message: SubmitText,
    ) -> Result<CoreReply, AskProblem> {
        let command = CoreCommand::SubmitText(message);
        place
            .ask(self.device_id, id, command, Some(self.answer_wait))
            .await
    }

    pub async fn list(&self) -> Result<Vec<WaitingMessage>, CommandError> {
        let mut waiting = read(&self.store, Reader::waiting_messages).await?;
        let may_have_arrived = locked(&self.may_have_arrived);
        for message in &mut waiting {
            message.may_have_arrived = may_have_arrived.contains_key(&message.id);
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
        let id = RequestId::new();
        if self.next(place.computer.id).await?.is_some() {
            self.keep(place, id, message).await?;
            return Ok(MessageSent::Waits);
        }
        let _turn = place.sending.lock().await;
        if place.is_live() && self.next(place.computer.id).await?.is_none() {
            drop(self.refuse_when_stopped(place).await?);
            match self.ask(place, id, message.clone()).await {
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
                Err(AskProblem::NoAnswer(_)) => {
                    self.mark_may_have_arrived(place.computer.id, id);
                }
            }
        }
        self.keep(place, id, message).await?;
        Ok(MessageSent::Waits)
    }

    async fn keep(
        &self,
        place: &Place,
        id: RequestId,
        message: SubmitText,
    ) -> Result<(), CommandError> {
        let _stopping = self.refuse_when_stopped(place).await?;
        let files = message
            .attachments
            .into_iter()
            .map(attachment_file)
            .collect::<Result<Vec<_>, _>>()?;
        let text = message.text.trim().to_owned();
        self.store
            .writer()
            .keep_waiting_message(id, place.computer.id, message.project_id, text, files)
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
            let message = SubmitText {
                project_id: message.project_id,
                text: message.text,
                attachments: files
                    .into_iter()
                    .map(|file| NewAttachment {
                        name: file.name,
                        base64: BASE64.encode(file.content),
                    })
                    .collect(),
            };
            if self.refuse_when_stopped(place).await.is_err() {
                return Ok(());
            }
            match self.ask(place, id, message).await {
                Ok(CoreReply::Done { .. } | CoreReply::AlreadyDone { .. }) => {
                    self.remove(id).await?;
                }
                Ok(CoreReply::Unfinished { .. }) => {
                    self.stop(id, unfinished(&place.computer.name)).await?;
                }
                Err(AskProblem::Refused(error)) => self.stop(id, error.message).await?,
                Err(AskProblem::OutOfReach(_)) => return Ok(()),
                Err(AskProblem::NoAnswer(_)) => {
                    self.mark_may_have_arrived(place.computer.id, id);
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use crewdeck_types::{ComputerConnection, LastView, PlaceProject, ProjectSource};
    use serde_json::Value;

    use super::super::copying::KeptCopy;
    use super::super::link::Link;
    use super::super::place::{KeptPart, Signals};
    use super::super::ssh::SshSetup;
    use super::super::wire::LinkVersion;
    use super::*;
    use crate::copies::CopyFolder;
    use crate::{conversation, snapshot};

    const SHORT: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(20);

    fn text(text: &str) -> SubmitText {
        SubmitText {
            project_id: ProjectId::new(),
            text: text.to_owned(),
            attachments: Vec::new(),
        }
    }

    #[tokio::test]
    async fn only_a_message_stops_waiting_for_a_side_that_stays_connected_but_never_answers() {
        let dir = tempfile::tempdir().unwrap();
        let (program, asked) = (dir.path().join("ssh"), dir.path().join("asked"));
        let hello = serde_json::to_string(&LinkVersion::of_this_crewdeck()).unwrap();
        let silent = format!(
            "#!/bin/sh\necho '{hello}'\nexec 3>&1 cat > '{}'\n",
            asked.display()
        );
        fs::write(&program, silent).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let setup = SshSetup {
            program,
            user_config: None,
            system_config: None,
            folder: dir.path().join("computers"),
            remote_access: crate::RemoteAccess::only_from(dir.path().join("policy.json")),
        };
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
        let writer = store.writer();
        let added = writer.add_computer("box".into(), "box".into());
        let place = Place::new(
            added.await.unwrap(),
            ComputerConnection::Connecting,
            None,
            KeptPart {
                copy: KeptCopy::new(CopyFolder::of(dir.path(), ComputerId::new()), None),
                taken: None,
                not_opened: None,
            },
            Arc::clone(&store),
            Signals::new(),
        );
        let link = Arc::new(Link::open(&setup, "box").await.unwrap());
        let view = LastView {
            snapshot: snapshot(&store).await.unwrap(),
            conversation: conversation(&store).await.unwrap(),
        };
        place.looked(&link, view).await;
        let device_id = DeviceId::new();
        let copies = CopySource::start(Arc::clone(&store), dir.path(), device_id);
        let messages = Messages::new(Arc::clone(&store), Arc::clone(&copies), device_id, SHORT);

        for message in ["first", "second"] {
            let sent = tokio::time::timeout(LONG, messages.send(&place, text(message)));
            assert_eq!(sent.await.unwrap().unwrap(), MessageSent::Waits);
        }
        let delivered = tokio::time::timeout(LONG, messages.deliver(&place));
        delivered.await.unwrap().unwrap();
        assert!(place.is_live());
        let waiting = messages.list().await.unwrap();
        let shown = waiting
            .iter()
            .map(|message| (message.text.as_str(), message.may_have_arrived));
        assert_eq!(
            shown.collect::<Vec<_>>(),
            [("first", true), ("second", false)]
        );

        let clone = CoreCommand::PlaceProject(Box::new(PlaceProject {
            source: ProjectSource::Clone {
                address: "git@code.invalid:acme/demo.git".to_owned(),
                folder: None,
            },
            copy: None,
        }));
        let cloned = tokio::time::timeout(SHORT * 5, place.request(device_id, clone));
        assert!(cloned.await.is_err(), "the clone did not get its own time");

        let asked = fs::read_to_string(&asked).unwrap();
        let ids = asked
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["ask"]["request"].take())
            .filter(|request| request["command"]["kind"] == "submitText")
            .map(|request| request["id"].as_str().unwrap().to_owned());
        let first = waiting[0].id.to_string();
        assert_eq!(ids.collect::<Vec<_>>(), [first.clone(), first]);

        let patient = Messages::new(Arc::clone(&store), copies, device_id, LONG * 3);
        tokio::select! {
            _ = patient.deliver(&place) => panic!("the other side answered"),
            third = async {
                tokio::time::sleep(SHORT).await;
                tokio::time::timeout(LONG, patient.send(&place, text("third"))).await
            } => assert_eq!(third.unwrap().unwrap(), MessageSent::Waits),
        }
        assert_eq!(messages.list().await.unwrap().len(), 3);

        messages.forget(ComputerId::new());
        assert!(messages.list().await.unwrap()[0].may_have_arrived);
        messages.forget(place.computer.id);
        assert!(!messages.list().await.unwrap()[0].may_have_arrived);
    }
}

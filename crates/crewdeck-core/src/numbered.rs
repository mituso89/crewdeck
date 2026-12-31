use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crewdeck_assistant::on_heap;
use crewdeck_store::RequestStart;
use crewdeck_types::{CommandError, CoreReply, CoreRequest, DeviceId, RequestId};
use tokio::sync::watch;

use crate::requests::{Look, Outcome};
use crate::{Core, command_error};

type Number = (DeviceId, RequestId);

#[derive(Default)]
pub(crate) struct RunningRequests(Mutex<HashMap<Number, watch::Receiver<()>>>);

struct Turn {
    running: Arc<RunningRequests>,
    number: Number,
    _until_dropped: watch::Sender<()>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.running.lock().remove(&self.number);
    }
}

impl RunningRequests {
    fn lock(&self) -> MutexGuard<'_, HashMap<Number, watch::Receiver<()>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(self: &Arc<Self>, number: Number) -> Result<Turn, watch::Receiver<()>> {
        let mut running = self.lock();
        if let Some(other) = running.get(&number) {
            return Err(other.clone());
        }
        let (until_dropped, ended) = watch::channel(());
        running.insert(number, ended);
        Ok(Turn {
            running: Arc::clone(self),
            number,
            _until_dropped: until_dropped,
        })
    }

    async fn turn(self: &Arc<Self>, number: Number) -> Turn {
        loop {
            match self.take(number) {
                Ok(turn) => return turn,
                Err(mut other) => while other.changed().await.is_ok() {},
            }
        }
    }
}

impl Core {
    pub async fn carry_out(
        self: &Arc<Self>,
        request: CoreRequest,
    ) -> Result<CoreReply, CommandError> {
        let core = Arc::clone(self);
        tokio::spawn(async move { core.carry_out_once(request).await })
            .await
            .map_err(|error| CommandError {
                message: error.to_string(),
            })?
    }

    async fn carry_out_once(&self, request: CoreRequest) -> Result<CoreReply, CommandError> {
        let CoreRequest {
            id,
            device_id,
            command,
        } = request;
        let Some(again) = Look::after(&command) else {
            let answer = self.answer(command).await?;
            return Ok(CoreReply::Done { answer });
        };
        let _turn = self.running.turn((device_id, id)).await;
        let writer = self.store.writer();
        match writer.start_request(device_id, id).await {
            Ok(RequestStart::New) => {}
            Ok(RequestStart::LeftOpen) => {
                let now = self.look(again).await?;
                return Ok(CoreReply::Unfinished { now });
            }
            Ok(RequestStart::Done) => {
                let now = self.look(again).await?;
                return Ok(CoreReply::AlreadyDone { now });
            }
            Err(error) => return Err(command_error(&error)),
        }
        let outcome = match on_heap(|| self.act(command)).await {
            Ok(outcome) => outcome,
            Err(refusal) => {
                if let Err(error) = writer.free_request(device_id, id).await {
                    eprintln!("crewdeck: the number of a refused request stays used: {error}");
                }
                return Err(refusal);
            }
        };
        if let Err(error) = writer.finish_request(device_id, id).await {
            eprintln!("crewdeck: a request was carried out but not marked as done: {error}");
        }
        let answer = match outcome {
            Outcome::Answer(answer) => *answer,
            Outcome::Look(look) => self.look(look).await?,
        };
        Ok(CoreReply::Done { answer })
    }
}

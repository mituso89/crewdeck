use crewdeck_types::{DeviceId, RequestId};
use rusqlite::params;

use crate::{Result, Writer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestStart {
    New,
    LeftOpen,
    Done,
}

impl Writer {
    pub async fn start_request(
        &self,
        device_id: DeviceId,
        request_id: RequestId,
    ) -> Result<RequestStart> {
        self.run(
            move |tx, now| {
                let key = params![device_id.to_string(), request_id.to_string(), now];
                let added = tx.execute(
                    "INSERT INTO handled_requests (device_id, request_id, started_at_ms)
                     VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
                    key,
                )?;
                if added > 0 {
                    return Ok(RequestStart::New);
                }
                let done = tx.query_row(
                    "SELECT done_at_ms IS NOT NULL FROM handled_requests
                     WHERE device_id = ?1 AND request_id = ?2",
                    [device_id.to_string(), request_id.to_string()],
                    |row| row.get(0),
                )?;
                Ok(if done {
                    RequestStart::Done
                } else {
                    RequestStart::LeftOpen
                })
            },
            |_| {},
        )
        .await
    }

    pub async fn finish_request(&self, device_id: DeviceId, request_id: RequestId) -> Result<()> {
        self.run(
            move |tx, now| {
                tx.execute(
                    "UPDATE handled_requests SET done_at_ms = ?3
                     WHERE device_id = ?1 AND request_id = ?2",
                    params![device_id.to_string(), request_id.to_string(), now],
                )?;
                Ok(())
            },
            |()| {},
        )
        .await
    }

    pub async fn free_request(&self, device_id: DeviceId, request_id: RequestId) -> Result<()> {
        self.run(
            move |tx, _now| {
                tx.execute(
                    "DELETE FROM handled_requests
                     WHERE device_id = ?1 AND request_id = ?2 AND done_at_ms IS NULL",
                    [device_id.to_string(), request_id.to_string()],
                )?;
                Ok(())
            },
            |()| {},
        )
        .await
    }
}

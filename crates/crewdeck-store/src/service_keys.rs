use crewdeck_types::{ServiceKey, ServiceKeyId};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::queries::{collect, parse};
use crate::{Error, Reader, Result, Writer};

const SELECT: &str = "SELECT id, service, name, created_at_ms, updated_at_ms FROM service_keys";

fn service_key_row(row: &Row<'_>) -> rusqlite::Result<ServiceKey> {
    Ok(ServiceKey {
        id: parse(row, 0)?,
        service: row.get(1)?,
        name: row.get(2)?,
        created_at_ms: row.get(3)?,
        updated_at_ms: row.get(4)?,
        only_in_memory: None,
    })
}

fn service_key(conn: &Connection, id: ServiceKeyId) -> Result<ServiceKey> {
    conn.query_row(
        &format!("{SELECT} WHERE id = ?1"),
        [id.to_string()],
        service_key_row,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound {
        kind: "service key",
        id: id.to_string(),
    })
}

impl Reader {
    pub fn service_keys(&self) -> Result<Vec<ServiceKey>> {
        collect(
            &self.conn,
            &format!("{SELECT} ORDER BY seq"),
            [],
            service_key_row,
        )
    }

    pub fn service_key(&self, id: ServiceKeyId) -> Result<ServiceKey> {
        service_key(&self.conn, id)
    }
}

impl Writer {
    pub async fn add_service_key(&self, key: ServiceKey) -> Result<ServiceKey> {
        self.write(move |tx, _now| {
            tx.execute(
                "INSERT INTO service_keys (id, service, name, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    key.id.to_string(),
                    key.service,
                    key.name,
                    key.created_at_ms,
                    key.updated_at_ms
                ],
            )?;
            service_key(tx, key.id)
        })
        .await
    }

    pub async fn mark_service_key_replaced(&self, id: ServiceKeyId) -> Result<ServiceKey> {
        self.write(move |tx, now| {
            tx.execute(
                "UPDATE service_keys SET updated_at_ms = ?1 WHERE id = ?2",
                params![now, id.to_string()],
            )?;
            service_key(tx, id)
        })
        .await
    }

    pub async fn delete_service_key(&self, id: ServiceKeyId) -> Result<()> {
        self.write(move |tx, _now| {
            service_key(tx, id)?;
            tx.execute("DELETE FROM service_keys WHERE id = ?1", [id.to_string()])?;
            Ok(())
        })
        .await
    }
}

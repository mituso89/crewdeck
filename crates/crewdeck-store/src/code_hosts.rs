use crewdeck_types::{CodeHost, CodeHostId, CodeHostKind, KeyLink};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::queries::{collect, parse};
use crate::{Error, Reader, Result, Writer};

const SELECT: &str =
    "SELECT id, address, kind, key_service, key_name, created_at_ms FROM code_hosts";

fn code_host_row(row: &Row<'_>) -> rusqlite::Result<CodeHost> {
    Ok(CodeHost {
        id: parse(row, 0)?,
        address: row.get(1)?,
        kind: parse(row, 2)?,
        key: KeyLink {
            service: row.get(3)?,
            name: row.get(4)?,
        },
        created_at_ms: row.get(5)?,
    })
}

fn code_host(conn: &Connection, id: CodeHostId) -> Result<CodeHost> {
    conn.query_row(
        &format!("{SELECT} WHERE id = ?1"),
        [id.to_string()],
        code_host_row,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound {
        kind: "code host",
        id: id.to_string(),
    })
}

impl Reader {
    pub fn code_hosts(&self) -> Result<Vec<CodeHost>> {
        collect(
            &self.conn,
            &format!("{SELECT} ORDER BY address"),
            [],
            code_host_row,
        )
    }

    pub fn code_host(&self, id: CodeHostId) -> Result<CodeHost> {
        code_host(&self.conn, id)
    }
}

impl Writer {
    pub async fn save_code_host(
        &self,
        kind: CodeHostKind,
        address: String,
        key: KeyLink,
    ) -> Result<CodeHost> {
        self.write(move |tx, now| {
            tx.execute(
                "INSERT INTO code_hosts (id, address, kind, key_service, key_name, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (address) DO UPDATE SET
                     kind = excluded.kind,
                     key_service = excluded.key_service,
                     key_name = excluded.key_name",
                params![
                    CodeHostId::new().to_string(),
                    address,
                    kind.as_str(),
                    key.service,
                    key.name,
                    now
                ],
            )?;
            Ok(tx.query_row(
                &format!("{SELECT} WHERE address = ?1"),
                [&address],
                code_host_row,
            )?)
        })
        .await
    }

    pub async fn delete_code_host(&self, id: CodeHostId) -> Result<()> {
        self.write(move |tx, _now| {
            code_host(tx, id)?;
            tx.execute("DELETE FROM code_hosts WHERE id = ?1", [id.to_string()])?;
            Ok(())
        })
        .await
    }
}

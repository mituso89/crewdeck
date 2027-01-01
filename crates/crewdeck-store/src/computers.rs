use std::sync::Arc;

use crewdeck_types::{Computer, ComputerId, LastView};
use rusqlite::{Row, params};

use crate::queries::{collect, parse};
use crate::{Error, Reader, Result, Writer};

fn computer_row(row: &Row<'_>) -> rusqlite::Result<Computer> {
    Ok(Computer {
        id: parse(row, 0)?,
        name: row.get(1)?,
        address: row.get(2)?,
    })
}

impl Reader {
    pub fn computers(&self) -> Result<Vec<Computer>> {
        collect(
            &self.conn,
            "SELECT id, name, address FROM computers ORDER BY created_at_ms, id",
            [],
            computer_row,
        )
    }

    pub fn last_views(&self) -> Result<Vec<(ComputerId, LastView, i64)>> {
        let stored = collect(
            &self.conn,
            "SELECT id, last_view, last_view_at_ms FROM computers WHERE last_view IS NOT NULL",
            [],
            |row| {
                Ok((
                    parse(row, 0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )?;
        Ok(stored
            .into_iter()
            .filter_map(|(id, view, at_ms)| Some((id, serde_json::from_str(&view).ok()?, at_ms)))
            .collect())
    }
}

impl Writer {
    pub async fn add_computer(&self, name: String, address: String) -> Result<Computer> {
        self.write(move |tx, now| {
            let computer = Computer {
                id: ComputerId::new(),
                name,
                address,
            };
            tx.execute(
                "INSERT INTO computers (id, name, address, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
                params![
                    computer.id.to_string(),
                    computer.name,
                    computer.address,
                    now
                ],
            )?;
            Ok(computer)
        })
        .await
    }

    pub async fn save_last_view(
        &self,
        id: ComputerId,
        view: Arc<LastView>,
        at_ms: i64,
    ) -> Result<()> {
        self.write_quietly(move |tx, _now| {
            let view = serde_json::to_string(view.as_ref())
                .map_err(|error| Error::Invalid(format!("the last view: {error}")))?;
            tx.execute(
                "UPDATE computers SET last_view = ?2, last_view_at_ms = ?3 WHERE id = ?1",
                params![id.to_string(), view, at_ms],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn remove_computer(&self, id: ComputerId) -> Result<()> {
        self.write(move |tx, _now| {
            let removed = tx.execute("DELETE FROM computers WHERE id = ?1", [id.to_string()])?;
            if removed == 0 {
                return Err(Error::NotFound {
                    kind: "computer",
                    id: id.to_string(),
                });
            }
            Ok(())
        })
        .await
    }
}

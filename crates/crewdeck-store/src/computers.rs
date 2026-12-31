use crewdeck_types::{Computer, ComputerId};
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

    pub fn lets_computers_in(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT let_computers_in FROM app_settings WHERE id = 1",
            [],
            |row| row.get(0),
        )?)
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

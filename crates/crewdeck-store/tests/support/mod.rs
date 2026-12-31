use std::path::Path;

use crewdeck_store::Store;
use rusqlite::Connection;
use tempfile::TempDir;

pub struct Upgraded {
    _dir: TempDir,
    pub store: Store,
    pub raw: Connection,
}

impl Upgraded {
    pub fn from(version: usize, rows: &str) -> Self {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut steps = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        steps.sort();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crewdeck.db");
        let old = Connection::open(&path).unwrap();
        for step in &steps[..version] {
            old.execute_batch(&std::fs::read_to_string(step).unwrap())
                .unwrap();
        }
        old.pragma_update(None, "user_version", i64::try_from(version).unwrap())
            .unwrap();
        old.execute_batch(rows).unwrap();
        drop(old);

        let store = Store::open(&path).unwrap();
        let raw = Connection::open(&path).unwrap();
        raw.pragma_update(None, "foreign_keys", true).unwrap();
        Self {
            _dir: dir,
            store,
            raw,
        }
    }

    pub fn takes(&self, insert: &str, values: &str) {
        self.raw
            .execute(&format!("{insert} VALUES ({values})"), [])
            .unwrap_or_else(|error| panic!("{values}: {error}"));
    }

    pub fn refuses(&self, insert: &str, values: &str) {
        let inserted = self.raw.execute(&format!("{insert} VALUES ({values})"), []);
        assert!(inserted.is_err(), "{values}");
    }

    pub fn count(&self, table: &str) -> i64 {
        self.raw
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }
}

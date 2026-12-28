//! SQLite storage behind the in-memory index.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, Result, Row};

use crate::index::{Involvement, Item, Key, Kind};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS items (
    kind TEXT NOT NULL,
    id INTEGER NOT NULL,
    project_id INTEGER,
    iid INTEGER,
    title TEXT NOT NULL,
    namespace TEXT NOT NULL,
    web_path TEXT NOT NULL,
    state TEXT NOT NULL,
    archived INTEGER NOT NULL,
    labels TEXT NOT NULL,
    people TEXT NOT NULL,
    mine INTEGER NOT NULL,
    assigned_to_me INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    run INTEGER NOT NULL, -- the full sync that last saw it
    PRIMARY KEY (kind, id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS picks (
    kind TEXT NOT NULL, id INTEGER NOT NULL, picked_at INTEGER NOT NULL,
    PRIMARY KEY (kind, id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS starred (project_id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS activity (project_id INTEGER PRIMARY KEY, last_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
";

pub struct Store(Connection);

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(db)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn init(db: Connection) -> Result<Self> {
        db.execute_batch(SCHEMA)?;
        Ok(Self(db))
    }

    /// Forgets everything, for when the GitLab or the user changes.
    pub fn clear(&mut self) -> Result<()> {
        self.0.execute_batch(
            "BEGIN; DELETE FROM items; DELETE FROM picks; DELETE FROM starred;
             DELETE FROM activity; DELETE FROM meta; COMMIT;",
        )
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.0
            .query_row("SELECT value FROM meta WHERE key = ?", [key], |r| r.get(0))
            .optional()
    }

    pub fn meta_number(&self, key: &str) -> Result<Option<i64>> {
        Ok(self.meta(key)?.and_then(|text| text.parse().ok()))
    }

    pub fn set_meta(&self, key: &str, value: impl ToString) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO meta VALUES (?, ?)",
            params![key, value.to_string()],
        )?;
        Ok(())
    }

    pub fn upsert(&mut self, items: &[Item], run: i64) -> Result<()> {
        let tx = self.0.transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT OR REPLACE INTO items
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )?;
            for item in items {
                insert.execute(params![
                    item.kind.as_str(),
                    item.id,
                    item.project_id,
                    item.iid,
                    item.title,
                    item.namespace,
                    item.web_path,
                    item.state,
                    item.archived,
                    serde_json::json!(item.labels).to_string(),
                    serde_json::json!(item.people).to_string(),
                    item.mine,
                    item.assigned_to_me,
                    item.created_at,
                    item.updated_at,
                    run,
                ])?;
            }
        }
        tx.commit()
    }

    /// Drops items that full sync number `run` did not see.
    pub fn sweep(&self, run: i64) -> Result<usize> {
        self.0.execute("DELETE FROM items WHERE run < ?", [run])
    }

    pub fn items(&self) -> Result<Vec<Item>> {
        self.0
            .prepare("SELECT * FROM items")?
            .query_map([], read_item)?
            .collect()
    }

    pub fn pick(&self, key: Key, at: i64) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO picks VALUES (?, ?, ?)",
            params![key.0.as_str(), key.1, at],
        )?;
        Ok(())
    }

    pub fn picks(&self) -> Result<HashMap<Key, i64>> {
        self.0
            .prepare("SELECT kind, id, picked_at FROM picks")?
            .query_map([], |row| Ok(((read_kind(row)?, row.get(1)?), row.get(2)?)))?
            .collect()
    }

    pub fn set_starred(&mut self, projects: &[i64]) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("DELETE FROM starred", [])?;
        for id in projects {
            tx.execute("INSERT OR IGNORE INTO starred VALUES (?)", [id])?;
        }
        tx.commit()
    }

    pub fn add_activity(&mut self, activity: &[(i64, i64)]) -> Result<()> {
        let tx = self.0.transaction()?;
        for (project, at) in activity {
            tx.execute(
                "INSERT INTO activity VALUES (?, ?)
                 ON CONFLICT DO UPDATE SET last_at = max(last_at, excluded.last_at)",
                [project, at],
            )?;
        }
        tx.commit()
    }

    pub fn involvement(&self) -> Result<Involvement> {
        Ok(Involvement {
            starred: self
                .0
                .prepare("SELECT project_id FROM starred")?
                .query_map([], |row| row.get(0))?
                .collect::<Result<_>>()?,
            activity: self
                .0
                .prepare("SELECT project_id, last_at FROM activity")?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_>>()?,
        })
    }
}

fn read_kind(row: &Row) -> Result<Kind> {
    let text: String = row.get("kind")?;
    Kind::parse(&text).ok_or(rusqlite::Error::InvalidQuery)
}

fn read_item(row: &Row) -> Result<Item> {
    let list = |column: &str| -> Result<Vec<String>> {
        Ok(serde_json::from_str(&row.get::<_, String>(column)?).unwrap_or_default())
    };
    Ok(Item {
        kind: read_kind(row)?,
        id: row.get("id")?,
        project_id: row.get("project_id")?,
        iid: row.get("iid")?,
        title: row.get("title")?,
        namespace: row.get("namespace")?,
        web_path: row.get("web_path")?,
        state: row.get("state")?,
        archived: row.get("archived")?,
        labels: list("labels")?,
        people: list("people")?,
        mine: row.get("mine")?,
        assigned_to_me: row.get("assigned_to_me")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::tests::item;

    #[test]
    fn items_survive_a_round_trip_and_sweeps_drop_the_unseen() {
        let mut store = Store::in_memory();
        let mut kept = item(Kind::Issue, 1, "Kept", "acme/shop");
        kept.labels = vec!["bug".into()];
        kept.people = vec!["Robin Example".into()];
        store
            .upsert(
                &[kept.clone(), item(Kind::Issue, 2, "Gone", "acme/shop")],
                1,
            )
            .unwrap();
        store.upsert(&[kept.clone()], 2).unwrap();
        assert_eq!(store.sweep(2).unwrap(), 1);
        assert_eq!(store.items().unwrap(), [kept]);
    }

    #[test]
    fn activity_keeps_the_latest_time() {
        let mut store = Store::in_memory();
        store.add_activity(&[(1, 50), (1, 20)]).unwrap();
        assert_eq!(store.involvement().unwrap().activity[&1], 50);
    }
}

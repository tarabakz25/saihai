//! SQLite storage. Every row keeps its lookup keys in columns and the record
//! itself as JSON, so adding a field to a record needs no migration.

use crate::model::*;
use anyhow::{Context as _, Result};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;

const MIGRATIONS: &[&str] = &["
    CREATE TABLE channels (id TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
    CREATE TABLE sessions (id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, created_at INTEGER NOT NULL, data TEXT NOT NULL);
    CREATE TABLE events (
        session_id TEXT NOT NULL, seq INTEGER NOT NULL, at INTEGER NOT NULL, data TEXT NOT NULL,
        PRIMARY KEY (session_id, seq)
    ) WITHOUT ROWID;
    CREATE TABLE plans (id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, created_at INTEGER NOT NULL, data TEXT NOT NULL);
    CREATE TABLE tasks (id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, created_at INTEGER NOT NULL, data TEXT NOT NULL);
    CREATE TABLE reports (id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, created_at INTEGER NOT NULL, data TEXT NOT NULL);
    CREATE TABLE attention_items (
        id TEXT PRIMARY KEY, channel_id TEXT NOT NULL, created_at INTEGER NOT NULL, resolved_at INTEGER, data TEXT NOT NULL
    );
    CREATE TABLE github_items (
        repo TEXT NOT NULL, number INTEGER NOT NULL, updated_at INTEGER NOT NULL, data TEXT NOT NULL,
        PRIMARY KEY (repo, number)
    );
    CREATE TABLE pull_details (
        repo TEXT NOT NULL, number INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (repo, number)
    );
    CREATE TABLE task_links (
        task_id TEXT NOT NULL, repo TEXT NOT NULL, number INTEGER NOT NULL, relation TEXT NOT NULL,
        PRIMARY KEY (task_id, repo, number, relation)
    );
    CREATE TABLE http_cache (url TEXT PRIMARY KEY, etag TEXT NOT NULL, body TEXT NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE seen (key TEXT PRIMARY KEY);
    CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"];

/// How long an unused HTTP answer is kept.
const CACHE_AGE: Millis = 14 * 24 * 60 * 60 * 1000;

pub struct Store {
    db: Mutex<Connection>,
}

fn encode(value: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

/// Skips a row this version cannot read instead of losing the whole list.
fn decode_all<T: DeserializeOwned>(rows: Vec<String>) -> Vec<T> {
    rows.iter()
        .filter_map(|row| match serde_json::from_str(row) {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::warn!(%error, "skipping an unreadable row");
                None
            }
        })
        .collect()
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db = Connection::open(path)
            .with_context(|| format!("cannot open the database at {}", path.display()))?;
        Self::prepare(db)
    }

    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(mut db: Connection) -> Result<Self> {
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        anyhow::ensure!(
            version as usize <= MIGRATIONS.len(),
            "this data was written by a newer version of Saihai; please update the app"
        );
        for (index, migration) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            let tx = db.transaction()?;
            tx.execute_batch(migration)?;
            tx.pragma_update(None, "user_version", index as u32 + 1)?;
            tx.commit()?;
        }
        db.execute("DELETE FROM http_cache WHERE at < ?1", [now() - CACHE_AGE])?;
        Ok(Self { db: Mutex::new(db) })
    }

    fn rows(&self, sql: &str, args: impl rusqlite::Params) -> Result<Vec<String>> {
        let db = self.db.lock();
        let mut query = db.prepare_cached(sql)?;
        let rows = query.query_map(args, |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn row<T: DeserializeOwned>(
        &self,
        sql: &str,
        args: impl rusqlite::Params,
    ) -> Result<Option<T>> {
        let text: Option<String> = self
            .db
            .lock()
            .prepare_cached(sql)?
            .query_row(args, |row| row.get(0))
            .optional()?;
        text.map(|text| Ok(serde_json::from_str(&text)?))
            .transpose()
    }

    fn run(&self, sql: &str, args: impl rusqlite::Params) -> Result<usize> {
        Ok(self.db.lock().prepare_cached(sql)?.execute(args)?)
    }

    // Channels

    pub fn channels(&self) -> Result<Vec<Channel>> {
        Ok(decode_all(
            self.rows("SELECT data FROM channels ORDER BY position", [])?,
        ))
    }

    pub fn channel(&self, id: &str) -> Result<Channel> {
        self.row("SELECT data FROM channels WHERE id = ?1", [id])?
            .context("that channel no longer exists")
    }

    pub fn save_channel(&self, channel: &Channel) -> Result<()> {
        self.run(
            "INSERT INTO channels (id, position, data)
             VALUES (?1, (SELECT COALESCE(MAX(position), 0) + 1 FROM channels), ?2)
             ON CONFLICT (id) DO UPDATE SET data = excluded.data",
            params![channel.id, encode(channel)?],
        )?;
        Ok(())
    }

    /// Forgets a channel and everything recorded in it.
    pub fn delete_channel(&self, id: &str) -> Result<()> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM events WHERE session_id IN (SELECT id FROM sessions WHERE channel_id = ?1)",
            [id],
        )?;
        tx.execute(
            "DELETE FROM task_links WHERE task_id IN (SELECT id FROM tasks WHERE channel_id = ?1)",
            [id],
        )?;
        // Settings are named `<what>:<id>`.
        tx.execute(
            "DELETE FROM settings WHERE substr(key, instr(key, ':') + 1) IN (
                 SELECT id FROM tasks WHERE channel_id = ?1
                 UNION SELECT id FROM sessions WHERE channel_id = ?1
                 UNION SELECT ?1
             )",
            [id],
        )?;
        for table in ["sessions", "plans", "tasks", "reports", "attention_items"] {
            tx.execute(&format!("DELETE FROM {table} WHERE channel_id = ?1"), [id])?;
        }
        tx.execute("DELETE FROM channels WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    // Sessions and their logs

    pub fn sessions(&self) -> Result<Vec<Session>> {
        Ok(decode_all(self.rows(
            "SELECT data FROM sessions ORDER BY created_at, rowid",
            [],
        )?))
    }

    pub fn session(&self, id: &str) -> Result<Session> {
        self.row("SELECT data FROM sessions WHERE id = ?1", [id])?
            .context("that session no longer exists")
    }

    pub fn save_session(&self, session: &Session) -> Result<()> {
        self.run(
            "INSERT INTO sessions (id, channel_id, created_at, data) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET data = excluded.data",
            params![
                session.id,
                session.channel_id,
                session.created_at,
                encode(session)?
            ],
        )?;
        Ok(())
    }

    pub fn append(&self, session_id: &str, event: &Event) -> Result<i64> {
        let data = encode(event)?;
        let db = self.db.lock();
        let seq = db
            .prepare_cached(
                "INSERT INTO events (session_id, seq, at, data)
                 VALUES (?1, (SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE session_id = ?1), ?2, ?3)
                 RETURNING seq",
            )?
            .query_row(params![session_id, now(), data], |row| row.get(0))?;
        Ok(seq)
    }

    /// The log, with every report about one tool use folded into its first entry.
    pub fn entries(&self, session_id: &str) -> Result<Vec<Entry>> {
        let rows: Vec<(i64, Millis, String)> = {
            let db = self.db.lock();
            let mut query = db.prepare_cached(
                "SELECT seq, at, data FROM events WHERE session_id = ?1 ORDER BY seq",
            )?;
            let rows = query.query_map([session_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut entries: Vec<Entry> = Vec::with_capacity(rows.len());
        let mut tools = std::collections::HashMap::new();
        for (seq, at, data) in rows {
            let Ok(event) = serde_json::from_str::<Event>(&data) else {
                continue;
            };
            if let Event::Tool(tool) = &event {
                if let Some(&index) = tools.get(&tool.id) {
                    let first: &mut Entry = &mut entries[index];
                    first.event = event;
                    continue;
                }
                tools.insert(tool.id.clone(), entries.len());
            }
            entries.push(Entry { seq, at, event });
        }
        Ok(entries)
    }

    pub fn has_entries(&self, session_id: &str) -> Result<bool> {
        Ok(self
            .db
            .lock()
            .prepare_cached("SELECT 1 FROM events WHERE session_id = ?1 LIMIT 1")?
            .exists([session_id])?)
    }

    // Plans, tasks, reports

    pub fn plans(&self) -> Result<Vec<Plan>> {
        Ok(decode_all(self.rows(
            "SELECT data FROM plans ORDER BY created_at, rowid",
            [],
        )?))
    }

    pub fn plan(&self, id: &str) -> Result<Plan> {
        self.row("SELECT data FROM plans WHERE id = ?1", [id])?
            .context("that plan no longer exists")
    }

    pub fn save_plan(&self, plan: &Plan) -> Result<()> {
        self.run(
            "INSERT INTO plans (id, channel_id, created_at, data) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET data = excluded.data",
            params![plan.id, plan.channel_id, plan.created_at, encode(plan)?],
        )?;
        Ok(())
    }

    pub fn tasks(&self) -> Result<Vec<Task>> {
        Ok(decode_all(self.rows(
            "SELECT data FROM tasks ORDER BY created_at, rowid",
            [],
        )?))
    }

    pub fn channel_tasks(&self, channel_id: &str) -> Result<Vec<Task>> {
        Ok(decode_all(self.rows(
            "SELECT data FROM tasks WHERE channel_id = ?1 ORDER BY created_at, rowid",
            [channel_id],
        )?))
    }

    pub fn task(&self, id: &str) -> Result<Task> {
        self.row("SELECT data FROM tasks WHERE id = ?1", [id])?
            .with_context(|| format!("there is no task {id}"))
    }

    pub fn save_task(&self, task: &Task) -> Result<()> {
        self.run(
            "INSERT INTO tasks (id, channel_id, created_at, data) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET data = excluded.data",
            params![task.id, task.channel_id, task.created_at, encode(task)?],
        )?;
        Ok(())
    }

    /// Reads, changes and writes a task in one step, so that concurrent
    /// changes to different fields do not undo each other.
    pub fn update_task(&self, id: &str, change: impl FnOnce(&mut Task)) -> Result<Task> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        let data: String = tx
            .query_row("SELECT data FROM tasks WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .with_context(|| format!("there is no task {id}"))?;
        let mut task: Task = serde_json::from_str(&data)?;
        change(&mut task);
        tx.execute(
            "UPDATE tasks SET data = ?2 WHERE id = ?1",
            params![id, encode(&task)?],
        )?;
        tx.commit()?;
        Ok(task)
    }

    pub fn reports(&self) -> Result<Vec<Report>> {
        Ok(decode_all(self.rows(
            "SELECT data FROM reports ORDER BY created_at, rowid",
            [],
        )?))
    }

    pub fn report(&self, id: &str) -> Result<Report> {
        self.row("SELECT data FROM reports WHERE id = ?1", [id])?
            .context("that report no longer exists")
    }

    pub fn save_report(&self, report: &Report) -> Result<()> {
        self.run(
            "INSERT INTO reports (id, channel_id, created_at, data) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET data = excluded.data",
            params![
                report.id,
                report.channel_id,
                report.created_at,
                encode(report)?
            ],
        )?;
        Ok(())
    }

    // Attention

    /// Items still waiting for the person, oldest first.
    pub fn open_attention(&self) -> Result<Vec<Attention>> {
        Ok(decode_all(self.rows(
            "SELECT data FROM attention_items WHERE resolved_at IS NULL ORDER BY created_at, rowid",
            [],
        )?))
    }

    pub fn attention(&self, id: &str) -> Result<Attention> {
        self.row("SELECT data FROM attention_items WHERE id = ?1", [id])?
            .context("that item no longer exists")
    }

    pub fn save_attention(&self, item: &Attention) -> Result<()> {
        self.run(
            "INSERT INTO attention_items (id, channel_id, created_at, resolved_at, data)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (id) DO UPDATE SET resolved_at = excluded.resolved_at, data = excluded.data",
            params![item.id, item.channel_id, item.created_at, item.resolved_at, encode(item)?],
        )?;
        Ok(())
    }

    /// Settles an item. False when it was settled before, so that two answers
    /// to one question cannot both count.
    pub fn settle_attention(&self, item: &Attention) -> Result<bool> {
        let settled = Attention {
            resolved_at: Some(now()),
            ..item.clone()
        };
        Ok(self.run(
            "UPDATE attention_items SET resolved_at = ?2, data = ?3 WHERE id = ?1 AND resolved_at IS NULL",
            params![item.id, settled.resolved_at, encode(&settled)?],
        )? > 0)
    }

    // GitHub mirror

    pub fn items(&self) -> Result<Vec<GithubItem>> {
        Ok(decode_all(self.rows(
            "SELECT data FROM github_items ORDER BY updated_at DESC",
            [],
        )?))
    }

    pub fn item(&self, repo: &str, number: u64) -> Result<Option<GithubItem>> {
        self.row(
            "SELECT data FROM github_items WHERE repo = ?1 AND number = ?2",
            params![repo, number as i64],
        )
    }

    pub fn save_items(&self, items: &[GithubItem]) -> Result<()> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO github_items (repo, number, updated_at, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (repo, number) DO UPDATE SET updated_at = excluded.updated_at, data = excluded.data",
            )?;
            for item in items {
                insert.execute(params![
                    item.repo,
                    item.number as i64,
                    item.updated_at,
                    encode(item)?
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_items(&self, repo: &str) -> Result<()> {
        self.run("DELETE FROM github_items WHERE repo = ?1", [repo])?;
        self.run("DELETE FROM pull_details WHERE repo = ?1", [repo])?;
        self.run(
            "DELETE FROM settings WHERE key = ?1",
            [format!("since:{repo}")],
        )?;
        self.run(
            "DELETE FROM http_cache WHERE url LIKE ?1",
            [format!("%/repos/{repo}/%")],
        )?;
        Ok(())
    }

    pub fn pull_detail(&self, repo: &str, number: u64) -> Result<Option<PullDetail>> {
        self.row(
            "SELECT data FROM pull_details WHERE repo = ?1 AND number = ?2",
            params![repo, number as i64],
        )
    }

    pub fn pull_details(&self) -> Result<Vec<PullDetail>> {
        Ok(decode_all(self.rows("SELECT data FROM pull_details", [])?))
    }

    pub fn save_pull_detail(&self, detail: &PullDetail) -> Result<()> {
        self.run(
            "INSERT INTO pull_details (repo, number, data) VALUES (?1, ?2, ?3)
             ON CONFLICT (repo, number) DO UPDATE SET data = excluded.data",
            params![detail.repo, detail.number as i64, encode(detail)?],
        )?;
        Ok(())
    }

    pub fn links(&self) -> Result<Vec<TaskLink>> {
        let db = self.db.lock();
        let mut query = db.prepare_cached(
            "SELECT task_id, repo, number, relation FROM task_links ORDER BY rowid",
        )?;
        let rows = query.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut links = Vec::new();
        for row in rows {
            let (task_id, repo, number, relation) = row?;
            links.push(TaskLink {
                task_id,
                repo,
                number: number as u64,
                relation: relation.parse()?,
            });
        }
        Ok(links)
    }

    pub fn link(&self, link: &TaskLink) -> Result<()> {
        self.run(
            "INSERT OR IGNORE INTO task_links (task_id, repo, number, relation) VALUES (?1, ?2, ?3, ?4)",
            params![link.task_id, link.repo, link.number as i64, link.relation.as_str()],
        )?;
        Ok(())
    }

    pub fn cached(&self, url: &str) -> Result<Option<(String, String)>> {
        Ok(self
            .db
            .lock()
            .prepare_cached("SELECT etag, body FROM http_cache WHERE url = ?1")?
            .query_row([url], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    pub fn cache(&self, url: &str, etag: &str, body: &str) -> Result<()> {
        self.run(
            "INSERT OR REPLACE INTO http_cache (url, etag, body, at) VALUES (?1, ?2, ?3, ?4)",
            params![url, etag, body, now()],
        )?;
        Ok(())
    }

    /// Records `key`; true the first time it is seen.
    pub fn first_time(&self, key: &str) -> Result<bool> {
        Ok(self.run("INSERT OR IGNORE INTO seen (key) VALUES (?1)", [key])? > 0)
    }

    /// Makes [`Store::first_time`] true again for `key`.
    pub fn forget(&self, key: &str) -> Result<()> {
        self.run("DELETE FROM seen WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .lock()
            .prepare_cached("SELECT value FROM settings WHERE key = ?1")?
            .query_row([key], |r| r.get(0))
            .optional()?)
    }

    /// Replaces a list kept as a setting in one step and returns the old one.
    pub fn change_list(
        &self,
        key: &str,
        change: impl FnOnce(Vec<String>) -> Vec<String>,
    ) -> Result<Vec<String>> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        let old: Option<String> = tx
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        let old: Vec<String> = old
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        tx.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, encode(&change(old.clone()))?],
        )?;
        tx.commit()?;
        Ok(old)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.run(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_updates_about_one_tool_use() {
        let store = Store::in_memory().unwrap();
        let tool = |state| {
            Event::Tool(ToolUse {
                id: "t1".into(),
                title: "cargo test".into(),
                kind: "execute".into(),
                state,
                detail: String::new(),
                diffs: vec![],
            })
        };
        store.append("s", &tool(ToolState::Running)).unwrap();
        store
            .append("s", &Event::Agent { text: "hi".into() })
            .unwrap();
        store.append("s", &tool(ToolState::Done)).unwrap();
        let entries = store.entries("s").unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].event, tool(ToolState::Done));
        assert_eq!(entries[0].seq, 1);
    }

    #[test]
    fn an_item_is_settled_only_once() {
        let store = Store::in_memory().unwrap();
        let item = Attention {
            id: "a".into(),
            channel_id: "c".into(),
            task_id: None,
            body: AttentionBody::Plan {
                plan_id: "p".into(),
                title: "t".into(),
            },
            created_at: 1,
            resolved_at: None,
        };
        store.save_attention(&item).unwrap();
        assert!(store.settle_attention(&item).unwrap());
        assert!(!store.settle_attention(&item).unwrap());
        assert!(store.open_attention().unwrap().is_empty());
        assert!(store.attention("a").unwrap().resolved_at.is_some());
    }

    #[test]
    fn a_removed_channel_leaves_no_settings() {
        let store = Store::in_memory().unwrap();
        for key in ["notes:c1", "notes:c2", "theme"] {
            store.set_setting(key, "x").unwrap();
        }
        store.delete_channel("c1").unwrap();
        assert_eq!(store.setting("notes:c1").unwrap(), None);
        assert!(store.setting("notes:c2").unwrap().is_some());
        assert!(store.setting("theme").unwrap().is_some());
    }

    #[test]
    fn remembers_what_was_seen() {
        let store = Store::in_memory().unwrap();
        assert!(store.first_time("a").unwrap());
        assert!(!store.first_time("a").unwrap());
    }

    #[test]
    fn refuses_data_from_a_newer_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saihai.db");
        drop(Store::open(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 999)
            .unwrap();
        assert!(Store::open(&path).is_err());
    }
}

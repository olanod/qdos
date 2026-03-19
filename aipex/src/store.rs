use std::path::Path;

use turso::{Connection, Database, params};

/// Single-file turso database for one aipe's persistent state.
///
/// Stores skill state (persisted between invocations) and key-value data.
/// Skill binaries are NOT stored here — they come from the OS skill registry.
pub struct Store {
    conn: Connection,
    #[allow(dead_code)]
    db: Database,
}

impl Store {
    pub async fn open(path: &Path) -> turso::Result<Self> {
        let path_str = path.to_str().unwrap_or("state.db");
        let db = turso::Builder::new_local(path_str).build().await?;
        let conn = db.connect()?;
        conn.query("PRAGMA journal_mode = WAL", ()).await?;
        conn.query("PRAGMA synchronous = NORMAL", ()).await?;
        let store = Store { conn, db };
        store.migrate().await?;
        Ok(store)
    }

    async fn migrate(&self) -> turso::Result<()> {
        self.conn
            .execute(
                "CREATE TABLE IF NOT EXISTS skill_state (
                    skill_name TEXT PRIMARY KEY,
                    state_blob BLOB NOT NULL,
                    updated_at INTEGER NOT NULL
                )",
                (),
            )
            .await?;
        self.conn
            .execute(
                "CREATE TABLE IF NOT EXISTS kv (
                    skill_name TEXT NOT NULL,
                    key TEXT NOT NULL,
                    value BLOB NOT NULL,
                    PRIMARY KEY (skill_name, key)
                )",
                (),
            )
            .await?;
        Ok(())
    }

    // -- skill_state --

    pub async fn load_state(&self, skill: &str) -> turso::Result<Option<Vec<u8>>> {
        let mut rows = self
            .conn
            .query(
                "SELECT state_blob FROM skill_state WHERE skill_name = ?1",
                params![skill],
            )
            .await?;
        match rows.next().await? {
            Some(row) => Ok(Some(row.get::<Vec<u8>>(0)?)),
            None => Ok(None),
        }
    }

    pub async fn save_state(&self, skill: &str, state: &[u8]) -> turso::Result<()> {
        let now = now_unix_secs();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO skill_state (skill_name, state_blob, updated_at)
                 VALUES (?1, ?2, ?3)",
                params![skill, state, now],
            )
            .await?;
        Ok(())
    }

    // -- kv --

    pub async fn kv_get(&self, skill: &str, key: &str) -> turso::Result<Option<Vec<u8>>> {
        let mut rows = self
            .conn
            .query(
                "SELECT value FROM kv WHERE skill_name = ?1 AND key = ?2",
                params![skill, key],
            )
            .await?;
        match rows.next().await? {
            Some(row) => Ok(Some(row.get::<Vec<u8>>(0)?)),
            None => Ok(None),
        }
    }

    pub async fn kv_put(&self, skill: &str, key: &str, value: &[u8]) -> turso::Result<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO kv (skill_name, key, value)
                 VALUES (?1, ?2, ?3)",
                params![skill, key, value],
            )
            .await?;
        Ok(())
    }
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn temp_store() -> Store {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("aipex-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        Store::open(&path).await.unwrap()
    }

    #[tokio::test]
    async fn state_roundtrip() {
        let store = temp_store().await;
        assert!(store.load_state("counter").await.unwrap().is_none());
        store
            .save_state("counter", b"\x05\x00\x00\x00")
            .await
            .unwrap();
        let state = store.load_state("counter").await.unwrap();
        assert_eq!(state.as_deref(), Some(b"\x05\x00\x00\x00".as_slice()));
    }

    #[tokio::test]
    async fn kv_roundtrip() {
        let store = temp_store().await;
        assert!(store.kv_get("counter", "total").await.unwrap().is_none());
        store.kv_put("counter", "total", b"\x42").await.unwrap();
        let val = store.kv_get("counter", "total").await.unwrap();
        assert_eq!(val.as_deref(), Some(b"\x42".as_slice()));
    }
}

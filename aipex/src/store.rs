use std::path::Path;
use std::sync::mpsc;

use qdos_system_api::aipex::{AsyncOpResult, ExecId};
use tracing::error;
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

    // -- schema-driven tables --

    /// Create tables for a skill based on its declared schema.
    /// Tables are namespaced as `skill_{skill_name}_{table_name}`.
    pub async fn install_skill(
        &self,
        skill_name: &str,
        schema: &qdos_system_api::msg::skill::SkillSchema,
    ) -> turso::Result<()> {
        for table in &schema.tables {
            let full_name = format!("skill_{skill_name}_{}", table.name);
            let mut col_defs = Vec::new();
            let mut pk_cols = Vec::new();

            for col in &table.columns {
                col_defs.push(format!("{} {}", col.name, col.col_type.sql_type()));
                if col.primary_key {
                    pk_cols.push(col.name.clone());
                }
            }

            let mut sql = format!(
                "CREATE TABLE IF NOT EXISTS \"{full_name}\" ({}",
                col_defs.join(", ")
            );
            if !pk_cols.is_empty() {
                sql.push_str(&format!(", PRIMARY KEY ({})", pk_cols.join(", ")));
            }
            sql.push(')');

            self.conn.execute(&sql, ()).await?;
        }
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

// -- Store worker: async task that owns the Store, driven by channels --

/// A request from the scheduler to the store worker.
pub struct StoreRequest {
    pub exec_id: ExecId,
    pub op_id: u32,
    pub op: StoreOp,
}

pub enum StoreOp {
    DbGet { skill: String, key: String },
    DbPut { skill: String, key: String, value: Vec<u8> },
    SaveState { skill: String, state: Vec<u8> },
}

/// A response from the store worker back to the scheduler.
pub struct StoreResponse {
    pub exec_id: ExecId,
    pub op_id: u32,
    pub result: AsyncOpResult,
}

/// Handle to send store requests from the sync scheduler thread.
#[derive(Clone)]
pub struct StoreTx {
    tx: mpsc::Sender<StoreRequest>,
}

impl StoreTx {
    pub fn send(&self, req: StoreRequest) {
        let _ = self.tx.send(req);
    }
}

/// Spawn the store worker. Returns a handle for the scheduler and a response
/// receiver it should poll.
///
/// The bridge: scheduler sends `StoreRequest` via `StoreTx` (std::sync::mpsc).
/// A relay task (spawn_blocking) forwards to the store worker's tokio channel.
/// Responses come back via `mpsc::Receiver<StoreResponse>`.
pub fn spawn_store_worker(
    store: Store,
) -> (StoreTx, mpsc::Receiver<StoreResponse>) {
    let (req_tx, req_rx) = mpsc::channel::<StoreRequest>();
    let (resp_tx, resp_rx) = mpsc::channel::<StoreResponse>();
    let (async_tx, mut async_rx) = tokio::sync::mpsc::unbounded_channel::<StoreRequest>();

    // Relay: std::sync::mpsc → tokio::sync::mpsc (runs on blocking thread)
    tokio::task::spawn_blocking(move || {
        while let Ok(req) = req_rx.recv() {
            if async_tx.send(req).is_err() {
                break;
            }
        }
    });

    // Store worker: processes requests asynchronously
    tokio::spawn(async move {
        while let Some(req) = async_rx.recv().await {
            let result = match req.op {
                StoreOp::DbGet { skill, key } => {
                    match store.kv_get(&skill, &key).await {
                        Ok(val) => AsyncOpResult::DbValue(val),
                        Err(e) => AsyncOpResult::Error(format!("db_get failed: {e}")),
                    }
                }
                StoreOp::DbPut { skill, key, value } => {
                    match store.kv_put(&skill, &key, &value).await {
                        Ok(()) => AsyncOpResult::DbPutOk,
                        Err(e) => AsyncOpResult::Error(format!("db_put failed: {e}")),
                    }
                }
                StoreOp::SaveState { skill, state } => {
                    match store.save_state(&skill, &state).await {
                        Ok(()) => AsyncOpResult::DbPutOk,
                        Err(e) => {
                            error!("failed to persist state for {skill}: {e}");
                            AsyncOpResult::Error(format!("save_state failed: {e}"))
                        }
                    }
                }
            };
            let _ = resp_tx.send(StoreResponse {
                exec_id: req.exec_id,
                op_id: req.op_id,
                result,
            });
        }
    });

    (StoreTx { tx: req_tx }, resp_rx)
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
    async fn install_skill_creates_tables() {
        use qdos_system_api::msg::skill::{ColumnDef, ColumnType, SkillSchema, TableDef};

        let store = temp_store().await;
        let schema = SkillSchema {
            tables: vec![TableDef {
                name: "items".into(),
                columns: vec![
                    ColumnDef {
                        name: "id".into(),
                        col_type: ColumnType::Text,
                        primary_key: true,
                    },
                    ColumnDef {
                        name: "data".into(),
                        col_type: ColumnType::Blob,
                        primary_key: false,
                    },
                ],
            }],
        };

        store.install_skill("counter", &schema).await.unwrap();

        // Verify table exists by inserting and querying
        store
            .conn
            .execute(
                "INSERT INTO skill_counter_items (id, data) VALUES ('k1', X'CAFE')",
                (),
            )
            .await
            .unwrap();
        let mut rows = store
            .conn
            .query("SELECT data FROM skill_counter_items WHERE id = 'k1'", ())
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        let data: Vec<u8> = row.get(0).unwrap();
        assert_eq!(data, vec![0xCA, 0xFE]);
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

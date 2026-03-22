//! Typed async client for talking to an aipex process over the frame protocol.
//!
//! Used by both the daemon (`from_stream`) and the CLI tool (`spawn`).

use std::collections::HashMap;
use std::sync::Arc;

use qdos_system_api::aipex::{AipexEvt, DaemonCmd, ExecId, ResolvedWireStage};
use qdos_system_api::frame;
use tokio::io;
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc};
use tracing::{debug, warn};

/// Configuration for spawning a new aipex process.
pub struct AipexConfig {
    pub id: u32,
    pub db_path: std::path::PathBuf,
}

/// Result of a completed pipeline execution.
pub struct ExecResult {
    pub output: Vec<u8>,
    pub gas_used: u64,
}

/// Events streamed during pipeline execution.
#[derive(Debug)]
pub enum ExecEvent {
    Log { source: String, content: String },
    Emit { source: String, data: Vec<u8> },
    Done { output: Vec<u8>, gas_used: u64 },
    Error(String),
}

/// Handle for a single in-flight execution.
pub struct ExecHandle {
    rx: mpsc::UnboundedReceiver<ExecEvent>,
}

impl ExecHandle {
    /// Receive the next event for this execution.
    pub async fn next(&mut self) -> Option<ExecEvent> {
        self.rx.recv().await
    }

    /// Collect all events and return the final result.
    pub async fn collect(mut self) -> io::Result<ExecResult> {
        while let Some(evt) = self.next().await {
            match evt {
                ExecEvent::Done { output, gas_used } => {
                    return Ok(ExecResult { output, gas_used });
                }
                ExecEvent::Error(e) => {
                    return Err(io::Error::other(e));
                }
                _ => continue,
            }
        }
        Err(io::Error::other("execution stream ended without result"))
    }
}

/// Typed async client for an aipex process.
pub struct AipexClient {
    cmd_tx: mpsc::UnboundedSender<DaemonCmd>,
    /// Per-exec event channels, keyed by ExecId.
    exec_map: Arc<Mutex<HashMap<ExecId, mpsc::UnboundedSender<ExecEvent>>>>,
    /// Broadcast channel for events not tied to a specific exec.
    _reader_handle: tokio::task::JoinHandle<()>,
}

impl AipexClient {
    /// Wrap an existing stream (daemon use — stream already connected).
    pub async fn from_stream(stream: UnixStream) -> io::Result<Self> {
        let (reader, writer) = stream.into_split();

        // Wait for Ready
        let mut reader = reader;
        match frame::read::<_, AipexEvt>(&mut reader).await? {
            Some(AipexEvt::Ready) => {}
            Some(other) => {
                return Err(io::Error::other(format!(
                    "expected Ready, got {other:?}"
                )));
            }
            None => {
                return Err(io::Error::other("aipex closed before Ready"));
            }
        }

        Self::build(reader, writer)
    }

    /// Spawn a new aipex process directly (no sandbox, for CLI/testing).
    pub async fn spawn(config: AipexConfig) -> io::Result<Self> {
        use std::os::unix::io::{IntoRawFd, FromRawFd, OwnedFd};

        let aipex_bin = std::env::var("AIPEX_BIN").unwrap_or_else(|_| {
            // Try to find the aipex binary next to the current executable.
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("aipex")))
                .filter(|p| p.exists())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "aipex".into())
        });

        // Create a Unix socketpair for IPC.
        let (ours, theirs) = UnixStream::pair()?;

        // The child's end needs to be passed as both stdin and stdout.
        // `try_clone()` dups the fd so each Stdio gets its own owned fd.
        let theirs_std: std::os::unix::net::UnixStream = theirs.into_std()?;
        let theirs_clone = theirs_std.try_clone()?;

        // Convert to OwnedFd → Stdio (UnixStream doesn't impl Into<Stdio> directly).
        let stdin_fd: OwnedFd = unsafe { OwnedFd::from_raw_fd(theirs_std.into_raw_fd()) };
        let stdout_fd: OwnedFd = unsafe { OwnedFd::from_raw_fd(theirs_clone.into_raw_fd()) };

        let mut cmd = Command::new(&aipex_bin);
        cmd.arg("--id")
            .arg(config.id.to_string())
            .arg("--db")
            .arg(config.db_path.to_str().unwrap_or("state.db"))
            .stdin(std::process::Stdio::from(stdin_fd))
            .stdout(std::process::Stdio::from(stdout_fd))
            .stderr(std::process::Stdio::inherit());

        // Forward RUST_LOG if set, otherwise default to warn to avoid noise.
        if std::env::var_os("RUST_LOG").is_none() {
            cmd.env("RUST_LOG", "warn");
        }

        let mut child = cmd.spawn()?;

        // Keep child alive in background.
        tokio::spawn(async move {
            let _ = child.wait().await;
        });

        Self::from_stream(ours).await
    }

    fn build(
        reader: tokio::net::unix::OwnedReadHalf,
        writer: tokio::net::unix::OwnedWriteHalf,
    ) -> io::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let exec_map: Arc<Mutex<HashMap<ExecId, mpsc::UnboundedSender<ExecEvent>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        // Writer task
        let writer = Arc::new(Mutex::new(writer));
        let writer_clone = writer.clone();
        tokio::spawn(Self::writer_loop(writer_clone, cmd_rx));

        // Reader task
        let exec_map_clone = exec_map.clone();
        let reader_handle = tokio::spawn(Self::reader_loop(reader, exec_map_clone));

        Ok(AipexClient {
            cmd_tx,
            exec_map,
            _reader_handle: reader_handle,
        })
    }

    async fn writer_loop(
        writer: Arc<Mutex<tokio::net::unix::OwnedWriteHalf>>,
        mut cmd_rx: mpsc::UnboundedReceiver<DaemonCmd>,
    ) {
        while let Some(cmd) = cmd_rx.recv().await {
            let mut w = writer.lock().await;
            if let Err(e) = frame::write(&mut *w, &cmd).await {
                warn!("AipexClient write error: {e}");
                break;
            }
        }
    }

    async fn reader_loop(
        mut reader: tokio::net::unix::OwnedReadHalf,
        exec_map: Arc<Mutex<HashMap<ExecId, mpsc::UnboundedSender<ExecEvent>>>>,
    ) {
        loop {
            let evt: Option<AipexEvt> = match frame::read(&mut reader).await {
                Ok(evt) => evt,
                Err(e) => {
                    warn!("AipexClient read error: {e}");
                    break;
                }
            };

            let Some(evt) = evt else {
                debug!("AipexClient: stream closed");
                break;
            };

            match evt {
                AipexEvt::Log { id, source, content } => {
                    Self::send_exec_event(&exec_map, id, ExecEvent::Log { source, content }).await;
                }
                AipexEvt::ScriptResult { id, output, gas_used } => {
                    Self::send_exec_event(&exec_map, id, ExecEvent::Done { output, gas_used }).await;
                    // Execution complete — remove from map
                    exec_map.lock().await.remove(&id);
                }
                AipexEvt::ScriptError { id, error } => {
                    Self::send_exec_event(&exec_map, id, ExecEvent::Error(error)).await;
                    exec_map.lock().await.remove(&id);
                }
                AipexEvt::Emit { id, source, data } => {
                    Self::send_exec_event(&exec_map, id, ExecEvent::Emit { source, data }).await;
                }
                AipexEvt::AsyncRequest { exec_id, op_id, .. } => {
                    // Daemon-side async ops — not yet implemented
                    debug!("AipexClient: async request exec={exec_id} op={op_id}");
                }
                _ => {
                    debug!("AipexClient: unhandled event");
                }
            }
        }
    }

    async fn send_exec_event(
        exec_map: &Arc<Mutex<HashMap<ExecId, mpsc::UnboundedSender<ExecEvent>>>>,
        exec_id: ExecId,
        event: ExecEvent,
    ) {
        let map = exec_map.lock().await;
        if let Some(tx) = map.get(&exec_id) {
            let _ = tx.send(event);
        }
    }

    /// Execute a pipeline. Returns an ExecHandle to stream events.
    pub async fn exec(
        &self,
        id: ExecId,
        stages: Vec<ResolvedWireStage>,
        gas: u64,
    ) -> ExecHandle {
        let (tx, rx) = mpsc::unbounded_channel();
        self.exec_map.lock().await.insert(id, tx);

        let _ = self.cmd_tx.send(DaemonCmd::ExecPipeline { id, stages, gas });

        ExecHandle { rx }
    }

    /// Send a shutdown command.
    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(DaemonCmd::Shutdown);
    }
}

impl Drop for AipexClient {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(DaemonCmd::Shutdown);
    }
}

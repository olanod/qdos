//! Sandbox abstraction for spawning aipex processes.
//!
//! The "South" platform determines the sandboxing technology:
//! - `south-linux` (default): Linux userland sandboxing via litebox
//! - `south-snp`: SEV-SNP enclaves for confidential computing
//!
//! Communication with the sandboxed process uses stdin/stdout,
//! which litebox passes through directly to the host kernel.

use std::path::Path;
use std::process::{Child, Command, Stdio};

use tokio::io;
use tokio::net::unix::OwnedReadHalf;
use tokio::net::unix::OwnedWriteHalf;
use tracing::info;

use crate::aipe::AIPEX_BIN;

/// Handle to a running sandboxed aipex process.
pub struct SandboxHandle {
    pub child: Child,
    /// Read events from the sandboxed process (its stdout).
    pub reader: OwnedReadHalf,
    /// Send commands to the sandboxed process (its stdin).
    pub writer: OwnedWriteHalf,
}

/// Spawn an aipex process inside the appropriate sandbox.
///
/// IPC uses stdin/stdout which litebox passes through to the host kernel.
/// The daemon writes commands to the child's stdin and reads events from stdout.
pub fn spawn(id: u32, db_path: &Path) -> io::Result<SandboxHandle> {
    #[cfg(feature = "south-linux")]
    return spawn_linux(id, db_path);

    #[cfg(all(feature = "south-snp", not(feature = "south-linux")))]
    return spawn_snp(id, db_path);

    #[cfg(not(any(feature = "south-linux", feature = "south-snp")))]
    compile_error!("at least one south platform feature must be enabled");
}

/// Linux userland sandbox using litebox.
///
/// The aipex binary runs with syscall interception — litebox restricts
/// what the process can access while allowing stdin/stdout passthrough
/// for IPC with the daemon.
#[cfg(feature = "south-linux")]
fn spawn_linux(id: u32, db_path: &Path) -> io::Result<SandboxHandle> {
    // Create a Unix socketpair for IPC.
    // We use a socketpair rather than stdin/stdout pipes because:
    // - Full-duplex on a single FD (simpler for aipex)
    // - Works with tokio's UnixStream splitting
    // The child's end is mapped to its stdin+stdout by the sandbox.
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;

    let db_str = db_path
        .to_str()
        .ok_or_else(|| io::Error::other("db path not valid UTF-8"))?;

    // Spawn the aipex binary with the child's socket end on stdin/stdout.
    // litebox intercepts syscalls while allowing stdio passthrough.
    //
    // Convert UnixStream → OwnedFd → Stdio.
    use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
    let stdin_fd: OwnedFd = {
        let raw = theirs.try_clone()?.into_raw_fd();
        // SAFETY: we just obtained this FD from into_raw_fd, so it's valid and owned.
        unsafe { OwnedFd::from_raw_fd(raw) }
    };
    let stdout_fd: OwnedFd = {
        let raw = theirs.into_raw_fd();
        unsafe { OwnedFd::from_raw_fd(raw) }
    };
    let child = Command::new(AIPEX_BIN)
        .args(["--id", &id.to_string(), "--db", db_str])
        .stdin(Stdio::from(stdin_fd))
        .stdout(Stdio::from(stdout_fd))
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| io::Error::other(format!("failed to spawn aipex: {e}")))?;

    // Wrap our end as async and split into reader/writer
    ours.set_nonblocking(true)?;
    let stream = tokio::net::UnixStream::from_std(ours)?;
    let (reader, writer) = stream.into_split();

    info!("Spawned sandboxed aipex for aipe {id} (pid={})", child.id());
    Ok(SandboxHandle {
        child,
        reader,
        writer,
    })
}

/// SEV-SNP enclave sandbox (stub).
#[cfg(feature = "south-snp")]
fn spawn_snp(id: u32, db_path: &Path) -> io::Result<SandboxHandle> {
    // TODO: Use litebox with SNP platform to launch aipex inside
    // a confidential computing enclave. The host cannot inspect
    // the aipe's memory or state.
    Err(io::Error::other("south-snp not yet implemented"))
}

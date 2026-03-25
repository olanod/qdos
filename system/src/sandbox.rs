//! Sandbox abstraction for spawning aipex processes.
//!
//! The "South" platform determines the sandboxing technology:
//! - `south-linux` (default): aipex self-sandboxes via litebox on x86_64,
//!   direct spawn on aarch64
//! - `south-snp`: SEV-SNP enclaves for confidential computing
//!
//! Each aipe gets its own volume (btrfs subvolume) as an opaque filesystem.
//! The aipex process manages its own storage internally — the daemon never
//! reads the volume contents.
//!
//! IPC uses a Unix socketpair mapped to the child's stdin/stdout.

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
/// `volume` is the aipe's private filesystem root (btrfs subvolume).
/// The aipex process owns this path and manages its own storage within it.
pub fn spawn(id: u32, volume: &Path) -> io::Result<SandboxHandle> {
    #[cfg(feature = "south-linux")]
    return spawn_linux(id, volume);

    #[cfg(all(feature = "south-snp", not(feature = "south-linux")))]
    return spawn_snp(id, volume);

    #[cfg(not(any(feature = "south-linux", feature = "south-snp")))]
    compile_error!("at least one south platform feature must be enabled");
}

#[cfg(feature = "south-linux")]
fn spawn_linux(id: u32, volume: &Path) -> io::Result<SandboxHandle> {
    use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};

    let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;

    let vol_str = volume
        .to_str()
        .ok_or_else(|| io::Error::other("volume path not valid UTF-8"))?;

    let stdin_fd: OwnedFd = {
        let raw = theirs.try_clone()?.into_raw_fd();
        unsafe { OwnedFd::from_raw_fd(raw) }
    };
    let stdout_fd: OwnedFd = {
        let raw = theirs.into_raw_fd();
        unsafe { OwnedFd::from_raw_fd(raw) }
    };

    let mut cmd = Command::new(AIPEX_BIN);
    // On x86_64, --sandbox tells aipex to re-exec itself through litebox
    #[cfg(target_arch = "x86_64")]
    cmd.arg("--sandbox");
    cmd.args(["--id", &id.to_string(), "--root", vol_str]);

    let child = cmd
        .stdin(Stdio::from(stdin_fd))
        .stdout(Stdio::from(stdout_fd))
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| io::Error::other(format!("failed to spawn aipex: {e}")))?;

    ours.set_nonblocking(true)?;
    let stream = tokio::net::UnixStream::from_std(ours)?;
    let (reader, writer) = stream.into_split();

    info!("Spawned aipex for aipe {id} (pid={})", child.id());
    Ok(SandboxHandle {
        child,
        reader,
        writer,
    })
}

/// SEV-SNP enclave sandbox (stub).
#[cfg(feature = "south-snp")]
fn spawn_snp(id: u32, volume: &Path) -> io::Result<SandboxHandle> {
    Err(io::Error::other("south-snp not yet implemented"))
}

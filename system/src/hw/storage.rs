use std::{fs::File, io::Write, path::Path};

use qdos_system_api::storage::{MountInfo, PartInfo};
use rustix::{
    fs::{Mode, OFlags, fchmod, fstat, mkdir, open, openat, renameat, stat},
    io::Errno,
    mount::{MountFlags, UnmountFlags, unmount},
    process::geteuid,
};
use tokio::{fs, io, task::spawn_blocking};
use tracing::{debug, info, warn};

/// The root filesystem's label (`ROOT_LABEL` in `qdboot/src/image/mod.rs`).
const ROOT_LABEL: &str = "qdos";
const ROOT_MOUNT: &str = "/qdos";
const LOG_DIR: &str = "/qdos/log";
/// The log of the last failure of the system process.
const FAILURE_LOG: &str = "/qdos/log/failure";

fn dev_path(name: &str) -> String {
    // name comes from uevent DEVNAME — must be a simple filename
    debug_assert!(!name.contains('/') && !name.contains(".."));
    format!("/dev/{name}")
}

/// Probes the disk or partition `name` for btrfs. Returns the filesystem if it
/// carries the root label.
pub async fn probe_root(name: &str) -> Option<btrfs::Info> {
    let dev = dev_path(name);
    let probed = spawn_blocking(move || btrfs::probe(dev)).await.map_err(io::Error::other);
    match probed.flatten() {
        Ok(Some(fs)) if fs.label == ROOT_LABEL => return Some(fs),
        Ok(Some(fs)) => debug!("btrfs on {name} label={:?} uuid={}, not mounted", fs.label, fs.uuid),
        Ok(None) => debug!("No btrfs on {name}"),
        Err(e) if e.raw_os_error() == Some(Errno::NOMEDIUM.raw_os_error()) => {
            debug!("No medium in {name}")
        }
        Err(e) => warn!("Failed to probe {name}: {e}"),
    }
    None
}

/// Mounts `fs`, found on `name`, at the root mount point: read-write if it can,
/// read-only otherwise.
pub async fn mount_root(name: &str, size_bytes: u64, fs: btrfs::Info) -> io::Result<MountInfo> {
    let dev = dev_path(name);
    let writable = spawn_blocking(move || {
        let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
        btrfs::mount(&dev, ROOT_MOUNT, flags).map(|()| true).or_else(|e| {
            warn!("Mounting {dev} read-write failed ({e}), trying read-only");
            btrfs::mount(&dev, ROOT_MOUNT, flags | MountFlags::RDONLY).map(|()| false)
        })
    })
    .await
    .map_err(io::Error::other)??;
    let mode = if writable { "read-write" } else { "read-only" };
    info!("Mounted root {name} at {ROOT_MOUNT} ({mode})");
    if fs::try_exists(FAILURE_LOG).await.unwrap_or(false) {
        info!("An earlier boot ended in a failure, its log is at {FAILURE_LOG}");
    }
    Ok(MountInfo {
        part: PartInfo { name: name.into(), dev_path: dev_path(name), size_bytes },
        label: fs.label,
        fs_uuid: fs.uuid,
        mount_point: ROOT_MOUNT.into(),
    })
}

/// Unmounts the root filesystem. One that was never mounted is no failure.
pub fn unmount_root() {
    match unmount(ROOT_MOUNT, UnmountFlags::empty()) {
        Ok(()) => info!("Unmounted {ROOT_MOUNT}"),
        Err(Errno::INVAL | Errno::NOENT) => {}
        Err(e) => warn!("Failed to unmount {ROOT_MOUNT}: {e}"),
    }
}

/// Writes the log of a failed system process, `header` then the `log` lines, to
/// the root, if one is mounted. Nothing that goes wrong stops the machine's end.
pub fn keep_failure_log(header: &str, log: &[u8]) {
    let dev = |path| stat(path).map(|s| s.st_dev).ok();
    if !matches!((dev(ROOT_MOUNT), dev("/")), (Some(root), Some(top)) if root != top) {
        warn!("supervisor: failure log: no root to keep it");
        return;
    }
    match write_failure_log(Path::new(LOG_DIR), header, log) {
        // The system always logs before it can fail: its lines were lost.
        Ok(()) if log.is_empty() => warn!("supervisor: failure log: kept, but empty"),
        Ok(()) => info!("supervisor: failure log: kept ({} bytes)", log.len()),
        Err(e) => warn!("supervisor: failure log: not kept: {e}"),
    }
}

/// Writes `header` and `log` to `failure` in `dir`, by replacing it whole. A
/// less-privileged process will share the root, so the directory must be ours
/// alone: then nothing else can have put a name in it.
fn write_failure_log(dir: &Path, header: &str, log: &[u8]) -> io::Result<()> {
    match mkdir(dir, Mode::RWXU) {
        Err(Errno::EXIST) => {}
        made => made?,
    }
    let dir = open(dir, OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?;
    if fstat(&dir)?.st_uid != geteuid().as_raw() {
        return Err(io::Error::other("the log directory belongs to someone else"));
    }
    fchmod(&dir, Mode::RWXU)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = openat(&dir, "failure.new", flags, Mode::RUSR | Mode::WUSR)?;
    fchmod(&file, Mode::RUSR | Mode::WUSR)?;
    let mut file = File::from(file);
    file.write_all(header.as_bytes())?;
    file.write_all(log)?;
    Ok(renameat(&dir, "failure.new", &dir, "failure")?)
}

/// Size in bytes of the disk or partition `name`, 0 if unknown.
pub async fn read_dev_size(name: &str) -> u64 {
    fs::read_to_string(format!("/sys/class/block/{name}/size"))
        .await
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(0, |sectors| sectors * 512)
}

/// Whether `name` is a whole disk with partitions.
pub async fn has_partitions(name: &str) -> bool {
    let Ok(mut entries) = fs::read_dir(format!("/sys/class/block/{name}")).await else {
        return false;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if fs::try_exists(entry.path().join("partition")).await.unwrap_or(false) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use super::*;

    #[test]
    fn a_failure_log_replaces_the_last_whole() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-failure-log/log");
        let _ = fs::remove_dir_all(&dir);
        // Left with other modes, as by an older system or the umask.
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("failure.new"), "stale").unwrap();
        fs::set_permissions(dir.join("failure.new"), fs::Permissions::from_mode(0o644)).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        write_failure_log(&dir, "first\n\n", b"a\nb\n").unwrap();
        assert_eq!(fs::read(dir.join("failure")).unwrap(), b"first\n\na\nb\n");
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("failure")), 0o600);

        write_failure_log(&dir, "second\n\n", b"c\n").unwrap();
        assert_eq!(fs::read(dir.join("failure")).unwrap(), b"second\n\nc\n");
        assert!(!dir.join("failure.new").exists());
    }
}

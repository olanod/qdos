use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::{fd::OwnedFd, unix::fs::FileExt},
    path::{Path, PathBuf},
    time::Duration,
};

use bootstate::{Copies, Position, SeqExhausted, Slot, env};
use qdos::storage::{MountInfo, PartInfo};
use rustix::{
    fs::{AtFlags, Mode, OFlags, StatVfsMountFlags, fchmod, fstat, mkdir, open, openat, renameat, stat, statvfs, unlinkat},
    io::Errno,
    mount::{MountFlags, UnmountFlags, mount, mount_remount, unmount},
    process::geteuid,
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::{fs, io, task::spawn_blocking, time::timeout};
use tracing::{debug, info, warn};

const ROOT_MOUNT: &str = "/qdos";
const MODELS_MOUNT: &str = "/models";
const LOG_DIR: &str = "/qdos/log";
/// The log of the last failure of the system process.
const FAILURE_LOG: &str = "/qdos/log/failure";
/// How long the device loop waits for a disk's GPT: two sectors and at most 1 MiB of
/// entries, from a working card, take a fraction of it. A drive that hangs (USB
/// storage's timeouts and resets can run for minutes) must not stall the loop.
pub(super) const GPT_READ_LIMIT: Duration = Duration::from_secs(5);

pub(crate) fn dev_path(name: &str) -> String {
    // name comes from uevent DEVNAME — must be a simple filename
    debug_assert!(!name.contains('/') && !name.contains(".."));
    format!("/dev/{name}")
}

/// The unique GUID of the partition `name`, read from its disk's GPT, as the kernel and
/// U-Boot write it: the uevent has it as `PARTUUID` only since Linux 6.13. Only a
/// partition named `data`, the root's name in our layout, is a candidate: no other
/// disk is opened. `None` for any other device, or one gone; an error for a `data`
/// partition whose disk gives none or does not answer within [`GPT_READ_LIMIT`]. The
/// read is abandoned then, not stopped: the blocked thread stays.
pub async fn part_uuid(name: &str) -> io::Result<Option<String>> {
    let Ok(uevent) = fs::read_to_string(format!("/sys/class/block/{name}/uevent")).await else {
        return Ok(None);
    };
    let field = |key| uevent.lines().find_map(|line| line.strip_prefix(key));
    if field("PARTNAME=") != Some("data") {
        return Ok(None);
    }
    let number = field("PARTN=").map(str::to_owned);
    let part = name.to_owned();
    let read = spawn_blocking(move || {
        let number = number.ok_or_else(|| io::Error::other("no PARTN"))?.parse().map_err(io::Error::other)?;
        let disk = disk_of(&part)?;
        let sector = std::fs::read_to_string(disk.join("queue/logical_block_size"))?;
        let sector = sector.trim().parse().map_err(io::Error::other)?;
        let disk = disk.file_name().and_then(|disk| disk.to_str()).ok_or_else(|| io::Error::other("no disk name"))?;
        let guid = gpt::partition_guid(File::open(dev_path(disk))?, sector, number);
        guid.map(|guid| guid.to_string()).ok_or_else(|| io::Error::other(format!("no GPT entry {number} on {disk} checks")))
    });
    let Ok(read) = timeout(GPT_READ_LIMIT, read).await else {
        return Err(io::Error::other(format!("its disk's GPT was not read within {GPT_READ_LIMIT:?}")));
    };
    read.map_err(io::Error::other)?.map(Some)
}

/// How often, in ms, the kernel checks a removable disk for media. Nothing else asks
/// it to without udev, and then a card put into a reader that is already there sends
/// no uevent (seen on the A7Z).
const MEDIA_POLL: &str = "2000";

/// Has the kernel check the disk `name` for media every [`MEDIA_POLL`] ms, if it is
/// removable and not checked so already: a card put in or taken out then sends a
/// `change` uevent with `DISK_MEDIA_CHANGE=1`.
pub async fn poll_media(name: &str) {
    let sys = Path::new("/sys/class/block").join(name);
    if crate::read_sysfs(sys.join("removable")).await != "1" || crate::read_sysfs(sys.join("events_poll_msecs")).await == MEDIA_POLL {
        return;
    }
    // A disk whose driver reports no media events refuses it.
    match fs::write(sys.join("events_poll_msecs"), MEDIA_POLL).await {
        Ok(()) => info!("{name} is removable: its media is checked every {MEDIA_POLL} ms"),
        Err(e) => debug!("{name} is removable, but its media is not checked: {e}"),
    }
}

/// Mounts the btrfs filesystem on `name` at the root mount point: read-write if it
/// can, read-only otherwise. Read-write it takes its whole partition, which is larger on a
/// card that is larger than the image.
pub async fn mount_root(name: &str) -> io::Result<MountInfo> {
    let dev = dev_path(name);
    let (fs, writable) = spawn_blocking(move || {
        let fs = btrfs::probe(&dev)?.ok_or_else(|| io::Error::other("no btrfs filesystem"))?;
        let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
        let writable = btrfs::mount(&dev, ROOT_MOUNT, flags).map(|()| true).or_else(|e| {
            warn!("Mounting {dev} read-write failed ({e}), trying read-only");
            btrfs::mount(&dev, ROOT_MOUNT, flags | MountFlags::RDONLY).map(|()| false)
        })?;
        if writable {
            let size = || statvfs(ROOT_MOUNT).map(|fs| fs.f_blocks * fs.f_frsize / 1_000_000);
            let before = size()?;
            match btrfs::grow(ROOT_MOUNT).and_then(|()| Ok(size()?)) {
                Ok(now) if now != before => {
                    info!("The filesystem on {dev} takes its whole partition: {now} MB, not {before}")
                }
                Ok(_) => {}
                Err(e) => warn!("The filesystem on {dev} stays at {before} MB: {e}"),
            }
        }
        io::Result::Ok((fs, writable))
    })
    .await
    .map_err(io::Error::other)??;
    let mode = if writable { "read-write" } else { "read-only" };
    info!("Mounted root {name} at {ROOT_MOUNT} ({mode})");
    if fs::try_exists(FAILURE_LOG).await.unwrap_or(false) {
        info!("An earlier boot ended in a failure, its log is at {FAILURE_LOG}");
    }
    Ok(MountInfo {
        part: PartInfo { name: name.into(), dev_path: dev_path(name), size_bytes: dev_size(name).await },
        label: fs.label,
        fs_uuid: fs.uuid,
        mount_point: ROOT_MOUNT.into(),
    })
}

/// Mounts the partition `models` on the disk of the root `root`, if it has one, where every app
/// can read it and none can write. A card from before it has none: apps do without.
pub async fn mount_models(root: &str) {
    let root = root.to_owned();
    let mounted = spawn_blocking(move || {
        let part = match partitions_named(&root, ["models"]) {
            Ok([part]) => part,
            Err(e) => return info!("No models: {e}"),
        };
        let flags = MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
        match mount(dev_path(&part), MODELS_MOUNT, "vfat", flags, c"umask=022") {
            Ok(()) => info!("Mounted {part} at {MODELS_MOUNT} (read-only)"),
            Err(e) => warn!("Failed to mount {part} at {MODELS_MOUNT}: {e}"),
        }
    });
    if let Err(e) = mounted.await {
        warn!("Mounting the models broke off: {e}");
    }
}

/// Unmounts the root filesystem, or remounts it read-only if it is busy. One that
/// was never mounted is no failure.
pub fn unmount_root() {
    match unmount(ROOT_MOUNT, UnmountFlags::empty()) {
        Ok(()) => info!("Unmounted {ROOT_MOUNT}"),
        Err(Errno::INVAL | Errno::NOENT) => {}
        Err(e) => {
            warn!("Failed to unmount {ROOT_MOUNT}: {e}");
            let flags = MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
            match mount_remount(ROOT_MOUNT, flags, c"") {
                Ok(()) => warn!("Remounted {ROOT_MOUNT} read-only"),
                Err(e) => warn!("Failed to remount {ROOT_MOUNT} read-only: {e}"),
            }
        }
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

/// Writes `header` and `log` to `failure` in `dir`, by replacing it whole.
fn write_failure_log(dir: &Path, header: &str, log: &[u8]) -> io::Result<()> {
    let dir = private_dir(dir)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = openat(&dir, "failure.new", flags, Mode::RUSR | Mode::WUSR)?;
    fchmod(&file, Mode::RUSR | Mode::WUSR)?;
    let mut file = File::from(file);
    file.write_all(header.as_bytes())?;
    file.write_all(log)?;
    Ok(renameat(&dir, "failure.new", &dir, "failure")?)
}

/// The directory `dir`, made if missing, as ours alone (mode 0700): a less-privileged
/// process will share the root, and then nothing else can have put a name in it.
pub(crate) fn private_dir(dir: &Path) -> io::Result<OwnedFd> {
    match mkdir(dir, Mode::RWXU) {
        Err(Errno::EXIST) => {}
        made => made?,
    }
    let fd = open(dir, OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?;
    if fstat(&fd)?.st_uid != geteuid().as_raw() {
        return Err(io::Error::other(format!("{} belongs to someone else", dir.display())));
    }
    fchmod(&fd, Mode::RWXU)?;
    Ok(fd)
}

/// The file `name` in the directory `dir`, open read-only, if both are there, and
/// the directory is ours. Nothing is made.
pub(crate) fn open_private(dir: &Path, name: &str) -> io::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = match open(dir, flags | OFlags::DIRECTORY, Mode::empty()) {
        Err(Errno::NOENT) => return Ok(None),
        dir => dir?,
    };
    if fstat(&dir)?.st_uid != geteuid().as_raw() {
        return Err(io::Error::other("its directory belongs to someone else"));
    }
    match openat(&dir, name, flags, Mode::empty()) {
        Err(Errno::NOENT) => Ok(None),
        file => Ok(Some(File::from(file?))),
    }
}

/// As [`open_private`], read: up to `limit` bytes of it and one more, so a longer
/// file shows as such. The bytes are in one piece of memory from the start: a caller can wipe
/// them, as no copy of them is left behind.
pub(crate) fn read_private(dir: &Path, name: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let Some(file) = open_private(dir, name)? else { return Ok(None) };
    let limit = limit as u64;
    // With room to spare it doesn't grow.
    let mut bytes = Vec::with_capacity(file.metadata()?.len().min(limit) as usize + 64);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// The first byte of a record's file, before its postcard.
const FORMAT: u8 = 1;
/// Far above a record's size, which is bounded: a longer file does not decode.
pub(crate) const RECORD_MAX: usize = 64 << 10;

/// A record as its file holds it: [`FORMAT`], then postcard. In one piece of memory from the
/// start, as [`read_private`]'s, if it is one that can be read again.
pub(crate) fn encode<T: Serialize>(record: &T) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(RECORD_MAX);
    bytes.push(FORMAT);
    postcard::to_extend(record, bytes).expect("a record serialises")
}

/// The record in a file's bytes, or `None` if they are not one.
pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    match bytes {
        [FORMAT, rest @ ..] => match postcard::take_from_bytes(rest) {
            Ok((record, [])) => Some(record),
            _ => None,
        },
        _ => None,
    }
}

/// The record `name` in the private directory `dir`, `what` in the log. One that is
/// missing, cannot be read or does not decode (logged) is empty. Nothing is written.
pub(crate) fn load<T: DeserializeOwned + Default>(dir: &Path, name: &str, what: &str) -> T {
    match read_private(dir, name, RECORD_MAX) {
        Ok(None) => T::default(),
        Ok(Some(bytes)) => decode(&bytes).unwrap_or_else(|| {
            warn!("{what} does not decode, so it counts as empty");
            T::default()
        }),
        Err(e) => {
            warn!("{what} cannot be read, so it counts as empty: {e}");
            T::default()
        }
    }
}

/// Replaces the record `name` in `dir` whole, as [`replace`] does.
pub(crate) fn save<T: Serialize>(dir: &Path, name: &str, record: &T) -> io::Result<()> {
    replace(dir, name, &encode(record))
}

/// Replaces the file `name` in the private directory `dir` whole with `bytes`, and
/// returns once it is on the device: written beside (mode 0600), synced, renamed
/// over, and the directory synced.
pub(crate) fn replace(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let dir = private_dir(dir)?;
    let new = format!("{name}.new");
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = openat(&dir, &new, flags, Mode::RUSR | Mode::WUSR)?;
    fchmod(&file, Mode::RUSR | Mode::WUSR)?;
    let mut file = File::from(file);
    file.write_all(bytes)?;
    file.sync_all()?;
    renameat(&dir, &new, &dir, name)?;
    Ok(rustix::fs::fsync(&dir)?)
}

/// Renames the file `name` in `dir` to `<name>.damaged`, in place of an earlier one.
pub(crate) fn put_aside(dir: &Path, name: &str) -> io::Result<()> {
    let dir = private_dir(dir)?;
    renameat(&dir, name, &dir, format!("{name}.damaged"))?;
    Ok(rustix::fs::fsync(&dir)?)
}

/// Deletes what [`put_aside`] left of the file `name` in `dir`, if there is any.
pub(crate) fn delete_aside(dir: &Path, name: &str) -> io::Result<()> {
    let dir = private_dir(dir)?;
    match unlinkat(&dir, format!("{name}.damaged"), AtFlags::empty()) {
        Ok(()) => Ok(rustix::fs::fsync(&dir)?),
        Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Whether `running` is the committed slot, as the boot state on the disk of the
/// partition `root` says.
pub(crate) fn is_committed(root: &str, running: Slot) -> io::Result<bool> {
    Ok(BootState::read(root)?.copies.current().is_some_and(|(_, state)| state.slot == running))
}

/// Commits `running` if this boot is a trial, once the root, mounted from the
/// partition `root`, has stayed mounted long enough, and tells whether it did. A
/// normal boot logs nothing.
pub async fn commit(root: &str, running: Slot) -> bool {
    let root = root.to_owned();
    let committed = spawn_blocking(move || write_commit(&root, running)).await;
    match committed.map_err(io::Error::other).and_then(|written| written) {
        Ok(true) => {
            info!("Committed slot {running}");
            true
        }
        Ok(false) => false,
        Err(e) => {
            warn!("Slot {running} stays uncommitted: {e}");
            false
        }
    }
}

/// Writes the state that commits `running`, if this boot is a trial, to the copies
/// on the disk of `root`, and tells whether it did. Returns only once the write is on
/// the device.
fn write_commit(root: &str, running: Slot) -> io::Result<bool> {
    let state = BootState::read(root)?;
    let Some(write) = trial_commit(&state.copies, running).map_err(io::Error::other)? else {
        return Ok(false);
    };
    // btrfs turns read-only on an error.
    if statvfs(ROOT_MOUNT)?.f_flag.contains(StatVfsMountFlags::RDONLY) {
        return Err(io::Error::other("the root is read-only"));
    }
    state.write(&write)?;
    Ok(true)
}

/// The two state copies on the disk of the root, as read.
pub(crate) struct BootState {
    parts: [String; 2],
    pub copies: Copies,
}

impl BootState {
    /// Reads the copies on the disk that holds the partition `root`.
    pub fn read(root: &str) -> io::Result<Self> {
        let parts = partitions_named(root, ["state1", "state2"])?;
        let blobs = parts
            .each_ref()
            .map(|part| copy_or_blank(part, |blob| File::open(dev_path(part))?.read_exact_at(blob, 0)));
        Ok(Self { copies: Copies::read(&blobs[0], &blobs[1]), parts })
    }

    /// Writes `write`, planned from these copies, and returns once it is on the
    /// device, through its write cache.
    pub fn write(&self, write: &bootstate::Write) -> io::Result<()> {
        let part = match write.position {
            Position::First => &self.parts[0],
            Position::Second => &self.parts[1],
        };
        let written = OpenOptions::new().write(true).open(dev_path(part)).and_then(|copy| {
            copy.write_all_at(&write.blob, 0)?;
            copy.sync_data()
        });
        written.map_err(|e| io::Error::other(format!("writing {part}: {e}")))
    }
}

/// The state copy on `part`, filled by `read`. One that cannot be read is invalid, as
/// for the boot script: blank, whatever a short read left in it.
fn copy_or_blank(part: &str, read: impl FnOnce(&mut env::Blob) -> io::Result<()>) -> env::Blob {
    let mut blob = [0; env::SIZE];
    if let Err(e) = read(&mut blob) {
        warn!("State copy {part} cannot be read, so it counts as invalid: {e}");
        blob = [0; env::SIZE];
    }
    blob
}

/// The write that commits `running`, if this boot is a trial: the running slot is not
/// the committed one, or no copy is valid.
fn trial_commit(copies: &Copies, running: Slot) -> Result<Option<bootstate::Write>, SeqExhausted> {
    match copies.current() {
        Some((_, state)) if state.slot == running => Ok(None),
        _ => copies.write(running, running).map(Some),
    }
}

/// The device names of the partitions named `names` on the disk that holds the
/// partition `root`, and on no other: a second disk cannot redirect a write.
pub(crate) fn partitions_named<const N: usize>(root: &str, names: [&str; N]) -> io::Result<[String; N]> {
    let mut found = [const { None }; N];
    for entry in std::fs::read_dir(disk_of(root)?)? {
        // Not every entry is a partition, nor even a directory.
        let Ok(uevent) = std::fs::read_to_string(entry?.path().join("uevent")) else {
            continue;
        };
        let field = |key| uevent.lines().find_map(|line| line.strip_prefix(key));
        let Some(at) = field("PARTNAME=").and_then(|name| names.iter().position(|n| *n == name)) else {
            continue;
        };
        found[at] = found[at].take().or(field("DEVNAME=").map(str::to_owned));
    }
    let missing = || io::Error::other(format!("the root's disk has no partition {}", names.join(" or ")));
    found.into_iter().collect::<Option<Vec<_>>>().and_then(|found| found.try_into().ok()).ok_or_else(missing)
}

/// The sysfs directory of the disk that holds the partition `part`.
pub(crate) fn disk_of(part: &str) -> io::Result<PathBuf> {
    let part = std::fs::canonicalize(format!("/sys/class/block/{part}"))?;
    let disk = part.parent().ok_or_else(|| io::Error::other("the partition has no disk"))?;
    Ok(disk.to_owned())
}

/// Size in bytes of the disk or partition `name`, 0 if unknown.
async fn dev_size(name: &str) -> u64 {
    fs::read_to_string(format!("/sys/class/block/{name}/size"))
        .await
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(0, |sectors| sectors * 512)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use bootstate::{Seq, State};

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

    fn state(seq: u32, slot: Slot, next: Slot) -> State {
        State { seq: Seq::new(seq).unwrap(), slot, next }
    }

    /// Two copies holding `states`; `None` is a blank copy.
    fn copies(states: [Option<State>; 2]) -> [env::Blob; 2] {
        states.map(|state| state.map_or([0; env::SIZE], |state| state.encode()))
    }

    /// Applies the commit of `running`, if there is one, and returns the current
    /// copy read back.
    fn commit_on(mut blobs: [env::Blob; 2], running: Slot) -> Option<(Position, State)> {
        let write = trial_commit(&Copies::read(&blobs[0], &blobs[1]), running).unwrap()?;
        let at = match write.position {
            Position::First => 0,
            Position::Second => 1,
        };
        blobs[at] = write.blob;
        Copies::read(&blobs[0], &blobs[1]).current()
    }

    /// A normal boot commits nothing; a trial, a fallback from a committed slot that
    /// did not load, or lost state commits the running slot over the other copy.
    #[test]
    fn only_a_boot_of_a_slot_not_committed_commits_it() {
        use Slot::{A, B};
        let rows = [
            ("a normal boot", [Some(state(3, A, A)), Some(state(2, B, B))], A, None),
            ("a normal boot, one copy", [None, Some(state(2, B, B))], B, None),
            ("a trial U-Boot could not consume", [Some(state(3, A, B)), Some(state(2, B, B))], A, None),
            ("a trial", [Some(state(3, A, A)), Some(state(2, A, B))], B, Some((Position::Second, state(4, B, B)))),
            ("a fallback", [None, Some(state(7, B, B))], A, Some((Position::First, state(8, A, A)))),
            ("lost state", [None, None], B, Some((Position::First, state(1, B, B)))),
        ];
        for (name, states, running, expected) in rows {
            assert_eq!(commit_on(copies(states), running), expected, "{name}");
        }
    }

    /// The other copy decides, and the commit goes over the unreadable one.
    #[test]
    fn an_unreadable_copy_is_invalid() {
        let newer = state(5, Slot::A, Slot::A).encode();
        // A short read that filled the copy with a valid state before failing.
        let failed = copy_or_blank("vda2", |blob| {
            *blob = state(6, Slot::B, Slot::B).encode();
            Err(io::ErrorKind::UnexpectedEof.into())
        });
        assert_eq!(failed, [0; env::SIZE]);
        let read = copy_or_blank("vda3", |blob| Ok(*blob = newer));
        assert_eq!(read, newer);
        assert_eq!(commit_on([failed, read], Slot::B), Some((Position::First, state(6, Slot::B, Slot::B))));
    }

    #[test]
    fn an_exhausted_seq_is_an_error() {
        let [first, second] = copies([Some(state(Seq::MAX.get(), Slot::A, Slot::A)), None]);
        assert_eq!(trial_commit(&Copies::read(&first, &second), Slot::B), Err(SeqExhausted));
    }
}

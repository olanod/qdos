//! The updater: writes a signed bundle from a drive into the slot that is not running,
//! records it on `/qdos` and arms its trial, and arms it again after a trial cut
//! short (`docs/how-it-works.md`, "Updates"). What to do is decided by
//! [`record::reconcile`], [`record::fell_back_from`] and [`record::offer`]; this
//! module reads and writes around them, in a blocking task of its own that takes
//! what happens in order.

mod record;

use std::{
    fmt,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

use bootstate::Slot;
use bundle::{Accept, FileSlot, Manifest, VerifyingKey};
use tokio::{sync::mpsc, task};
use tracing::{debug, info, warn};

use super::{
    sleep::Writing,
    storage::{self, BootState},
};
use crate::bus::Bus;
use record::{ATTEMPTS, Boot, Bundle, Now, Offer, Pending, Phase, Record, fell_back_from, offer, reconcile};

const BOARD: &str = "/etc/qdos/board";
const BUNDLE_PUB: &str = "/etc/qdos/bundle.pub";
const RECORD_DIR: &str = "/qdos/update";

/// What a bundle must match: the key and the board in the image.
pub struct Trust {
    key: VerifyingKey,
    board: String,
}

impl Trust {
    /// Reads the key and the board from the image. Without either no slot is ever
    /// written, which is logged once, here.
    pub fn read() -> Option<Self> {
        let key = match std::fs::read(BUNDLE_PUB) {
            Ok(key) => key,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                info!("No bundle key: updates are off");
                return None;
            }
            Err(e) => {
                warn!("{BUNDLE_PUB}: {e}: updates are off");
                return None;
            }
        };
        let Ok(key) = VerifyingKey::try_from(&key[..]) else {
            warn!("{BUNDLE_PUB} is not a key of {} bytes: updates are off", bundle::PUBLIC_KEY);
            return None;
        };
        match std::fs::read_to_string(BOARD).map(|board| board.trim().to_owned()) {
            Ok(board) if !board.is_empty() => Some(Self { key, board }),
            _ => {
                warn!("No board name in {BOARD}: updates are off");
                None
            }
        }
    }
}

/// The updater's task, fed in order.
pub struct Updater(mpsc::UnboundedSender<Message>);

enum Message {
    /// The root is mounted, or this boot committed its slot.
    Boot { committed: bool },
    /// A block device appeared, or was there when the root was mounted.
    Disk(String),
}

impl Updater {
    /// Starts the updater for the root mounted from the partition `root`, in a boot of
    /// `running` that `uncommitted` says was booted with `qd.trial` or lost state, and
    /// compares the record with the boot state first. It stops once this is dropped;
    /// a bundle it is reading fails at its next read once the system is stopping, as
    /// `bus` tells.
    pub fn start(trust: Trust, root: String, running: Slot, uncommitted: bool, writing: Writing, bus: Bus) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(Message::Boot { committed: false });
        let mut updater = Task { trust, root, running, uncommitted, fell_back: false, bus };
        let act = move |message| match message {
            Message::Boot { committed } => {
                // A commit is written only in a trial: one not booted as such fell back.
                updater.fell_back |= committed && !updater.uncommitted;
                updater.uncommitted &= !committed;
                updater.reconcile();
            }
            Message::Disk(name) => updater.offer(&name),
        };
        task::spawn_blocking(move || take(rx, &writing, act));
        Self(tx)
    }

    /// The block device `name` is there: if it holds a bundle, it is offered.
    pub fn disk(&self, name: &str) {
        let _ = self.0.send(Message::Disk(name.to_owned()));
    }

    /// This boot committed its slot.
    pub fn committed(&self) {
        let _ = self.0.send(Message::Boot { committed: true });
    }
}

/// Has `act` act on each message, during which no sleep begins, by `writing`.
fn take<M>(mut messages: mpsc::UnboundedReceiver<M>, writing: &Writing, mut act: impl FnMut(M)) {
    while let Some(message) = messages.blocking_recv() {
        let _writing = writing.blocking_read();
        act(message);
    }
}

struct Task {
    trust: Trust,
    /// The partition the root was mounted from; the slots and state copies are on its disk.
    root: String,
    running: Slot,
    uncommitted: bool,
    fell_back: bool,
    bus: Bus,
}

impl Task {
    /// The boot as it is now, or `None` (logged) if the state cannot be read.
    fn now(&self) -> Option<Now> {
        let state = BootState::read(&self.root).inspect_err(|e| warn!("Updater: no boot state: {e}")).ok()?;
        let state = state.copies.current().map(|(_, state)| state);
        Some(Now { running: self.running, state, uncommitted: self.uncommitted, fell_back: self.fell_back })
    }

    /// Compares the record with the boot state, and acts on it.
    fn reconcile(&self) {
        let Some(now) = self.now() else { return };
        let mut record = load(Path::new(RECORD_DIR));
        if let Some((slot, held)) = fell_back_from(&record, &now) {
            record.set_holds(slot, None);
            let tag = Tag(held, None);
            self.keep(&record, tag);
            info!("{tag}: slot {slot} did not load and is committed over, so it no longer counts as there");
        }
        let Some(pending) = record.pending.clone() else { return };
        let (tag, target) = (Tag(pending.bundle, None), pending.target);
        match reconcile(&record, &now) {
            Boot::Nothing => {}
            Boot::Drop => {
                record.pending = None;
                self.keep(&record, tag);
                info!("{tag}: its write to slot {target} was cut short, forgotten");
            }
            Boot::Landed => {
                record.pending = None;
                record.set_holds(target, Some(pending.bundle));
                self.keep(&record, tag);
                info!("{tag}: committed in slot {target}");
            }
            Boot::Rearm { attempts } => {
                if attempts > pending.attempts {
                    info!("{tag}: its trial in slot {target} did not commit");
                } else {
                    info!("{tag}: slot {target} was not armed");
                }
                self.rearm(record, Pending { attempts, ..pending });
            }
            Boot::GiveUp => {
                record.pending = None;
                record.set_holds(target, Some(pending.bundle));
                record.fail(pending.bundle.id);
                self.keep(&record, tag);
                warn!("{tag} failed: its trial in slot {target} did not commit, {ATTEMPTS} times");
            }
        }
    }

    /// Arms `pending`'s slot again, if it still holds the image.
    fn rearm(&self, mut record: Record, pending: Pending) {
        let (tag, target, attempt) = (Tag(pending.bundle, None), pending.target, pending.attempts.saturating_add(1));
        match self.holds(target, pending.image_len, &pending.image_sha256) {
            Ok(true) => match self.arm(&mut record, pending) {
                Ok(()) => info!("Slot {target} armed again (attempt {attempt} of {ATTEMPTS})"),
                Err(e) => warn!("{tag}: slot {target} not armed again: {e}"),
            },
            Ok(false) => {
                record.pending = None;
                self.keep(&record, tag);
                warn!("{tag}: slot {target} no longer holds its image, not armed again");
            }
            Err(e) => warn!("{tag}: slot {target} cannot be read, not armed again: {e}"),
        }
    }

    /// Records `pending` as armed, with the `seq` the arm will have, then arms its slot
    /// from the committed one, each synced. Only the running slot may be committed:
    /// an arm from a trial would commit it.
    fn arm(&self, record: &mut Record, mut pending: Pending) -> io::Result<()> {
        let state = BootState::read(&self.root)?;
        let committed = state.copies.current().map(|(_, state)| state.slot);
        if committed != Some(self.running) || pending.target == self.running {
            return Err(io::Error::other(format!("slot {} is not the committed one", self.running)));
        }
        let write = state.copies.write(self.running, pending.target).map_err(io::Error::other)?;
        pending.phase = Phase::Armed { seq: write.state.seq.get() };
        record.pending = Some(pending);
        save(Path::new(RECORD_DIR), record)?;
        state.write(&write)
    }

    /// Offers the bundle on the drive `name`, if it holds one.
    fn offer(&self, name: &str) {
        let file = match bundle_drive(name, &self.root) {
            Ok(Some(file)) => file,
            Ok(None) => return,
            Err(e) => return debug!("Updater: {name} is not read: {e}"),
        };
        let mut reader = Stoppable { file, bus: &self.bus };
        let accept = Accept { key: &self.trust.key, board: &self.trust.board };
        let verified = match bundle::read_header(&mut reader, &accept) {
            Ok(verified) => verified,
            Err(e) => return warn!("Bundle on {name} refused: {e}"),
        };
        let bundle = Bundle { id: verified.id, version: verified.manifest.version };
        let tag = Tag(bundle, Some(name));
        let Some(now) = self.now() else { return };
        let mut record = load(Path::new(RECORD_DIR));
        let manifest = verified.manifest;
        let target = loop {
            match offer(&record, &now, bundle) {
                Offer::Install(target) => break target,
                Offer::Trial => return info!("{tag}: ignored, a trial is running"),
                Offer::Failed => return info!("{tag}: ignored, it failed before"),
                // The slot is looked at: a card written anew keeps the record but not the slots.
                Offer::In(slot) => match self.holds(slot, manifest.image_len, &manifest.image_sha256) {
                    Ok(true) => return info!("{tag}: already in slot {slot}"),
                    Ok(false) => record.forget(slot),
                    Err(e) => return warn!("{tag}: slot {slot} cannot be read, to see if it is there: {e}"),
                },
            }
        };
        self.install(record, manifest, &mut reader, target, tag);
    }

    /// Writes the image of `manifest`, which `reader` is at, to `target`, recorded
    /// before and after, and arms it. The image on the drive is checked first, with
    /// nothing written: every copy of a bundle has its id, so only an image that does
    /// not fit the slot marks it failed, not a bad copy nor a write that went wrong.
    fn install(&self, mut record: Record, manifest: Manifest, reader: &mut Stoppable, target: Slot, tag: Tag) {
        let (slot, size) = match self.open_slot(target, true) {
            Ok(slot) => slot,
            Err(e) => return warn!("{tag}: not installed, slot {target} cannot be opened: {e}"),
        };
        let checked = reader.file.stream_position().map_err(bundle::Error::Read).and_then(|image_at| {
            bundle::check_image(reader, &manifest, size)?;
            reader.file.seek(SeekFrom::Start(image_at)).map_err(bundle::Error::Read)
        });
        match checked {
            Ok(_) => {}
            Err(e @ bundle::Error::ImageLength(_)) => {
                record.fail(tag.0.id);
                self.keep(&record, tag);
                return warn!("{tag} failed: {e}");
            }
            Err(e) => return warn!("{tag}: not installed, nothing written: {e}"),
        }
        let pending = Pending {
            bundle: tag.0,
            image_len: manifest.image_len,
            image_sha256: manifest.image_sha256,
            target,
            phase: Phase::Writing,
            attempts: 0,
        };
        record.set_holds(target, None);
        record.pending = Some(pending.clone());
        if let Err(e) = save(Path::new(RECORD_DIR), &record) {
            return warn!("{tag}: not installed, the update record cannot be written: {e}");
        }
        // A hash that no longer matches means the drive changed since its check.
        if let Err(e) = bundle::write_image(reader, &manifest, &mut FileSlot::new(&slot, 0..size)) {
            record.pending = None;
            self.keep(&record, tag);
            return warn!("{tag}: not installed: {e}");
        }
        match self.arm(&mut record, pending) {
            Ok(()) => info!("{tag}: written to slot {target}, armed"),
            Err(e) => warn!("{tag}: written to slot {target}, not armed: {e}"),
        }
    }

    /// Saves `record`, about the bundle of `tag`, after a step that needs it on the
    /// device only to save work: the next boot finds out what it was otherwise. The
    /// step is logged after, so that its line tells the record is on the device.
    fn keep(&self, record: &Record, tag: Tag) {
        if let Err(e) = save(Path::new(RECORD_DIR), record) {
            warn!("{tag}: the update record cannot be written: {e}");
        }
    }

    /// Whether `slot` holds the image of `len` bytes with the hash `sha256`.
    fn holds(&self, slot: Slot, len: u64, sha256: &[u8; 32]) -> io::Result<bool> {
        let (file, size) = self.open_slot(slot, false)?;
        bundle::holds(&mut FileSlot::new(&file, 0..size), len, sha256)
    }

    /// The partition of `slot` on the root's disk, and its size. The running slot is only read.
    fn open_slot(&self, slot: Slot, write: bool) -> io::Result<(File, u64)> {
        if write && slot == self.running {
            return Err(io::Error::other(format!("slot {slot} is running")));
        }
        let [a, b] = storage::partitions_named(&self.root, ["slot-a", "slot-b"])?;
        let part = match slot {
            Slot::A => a,
            Slot::B => b,
        };
        let file = OpenOptions::new().read(true).write(write).open(storage::dev_path(&part))?;
        let len = (&file).seek(SeekFrom::End(0))?;
        Ok((file, len))
    }
}

/// Where bundles come from: a whole disk that is not the root's and starts with the
/// bundle tag, such as a USB stick the laptop wrote with `dd`, or a drive given to
/// QEMU, opened at its start. `None` for any other device.
fn bundle_drive(name: &str, root: &str) -> io::Result<Option<File>> {
    let sys = Path::new("/sys/class/block").join(name);
    if sys.join("partition").exists() || std::fs::canonicalize(&sys)? == storage::disk_of(root)? {
        return Ok(None);
    }
    let mut file = File::open(storage::dev_path(name))?;
    let mut tag = [0; bundle::MAGIC.len()];
    match file.read_exact(&mut tag) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        read => read?,
    }
    if tag != bundle::MAGIC {
        return Ok(None);
    }
    file.rewind()?;
    Ok(Some(file))
}

/// A drive read until the system stops: then the next read fails, which leaves a slot
/// being written without its first block, the safe state.
struct Stoppable<'a> {
    file: File,
    bus: &'a Bus,
}

impl Read for Stoppable<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.bus.lock().retains("system/stopping") {
            return Err(io::Error::other("the system is stopping"));
        }
        self.file.read(buf)
    }
}

/// A bundle in the log: the start of its id, its version, and where it was found.
#[derive(Clone, Copy)]
struct Tag<'a>(Bundle, Option<&'a str>);

impl fmt::Display for Tag<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Tag(Bundle { id, version }, drive) = self;
        write!(f, "Bundle {:02x}{:02x}{:02x}{:02x} version {version}", id[0], id[1], id[2], id[3])?;
        match drive {
            Some(drive) => write!(f, " on {drive}"),
            None => Ok(()),
        }
    }
}

const RECORD: &str = "record";

/// The record in `dir`, empty if there is none that reads: a normal boot writes nothing.
fn load(dir: &Path) -> Record {
    storage::load(dir, RECORD, "The update record")
}

/// Replaces the record in `dir` whole, and returns once it is on the device.
fn save(dir: &Path, record: &Record) -> io::Result<()> {
    storage::save(dir, RECORD, record)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-update").join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.parent().unwrap()).unwrap();
        dir
    }

    #[test]
    fn the_record_is_replaced_whole_in_a_private_directory() {
        let dir = dir("record");
        assert_eq!(load(&dir), Record::default(), "no directory");
        assert!(!dir.exists(), "loading wrote");
        let mut record = Record::default();
        record.fail([4; 32]);
        save(&dir, &record).unwrap();
        assert_eq!(load(&dir), record);
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(RECORD)), 0o600);
        assert!(!dir.join("record.new").exists());

        fs::write(dir.join(RECORD), b"\x01garbage").unwrap();
        assert_eq!(load(&dir), Record::default(), "a record that does not decode");
        save(&dir, &record).unwrap();
        assert_eq!(load(&dir), record);
    }

    #[test]
    fn no_sleep_begins_while_it_acts() {
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(()).unwrap();
        drop(tx);
        let (writing, mut acted) = (Writing::default(), false);
        take(rx, &writing, |()| acted = writing.try_write().is_err());
        assert!(acted && writing.try_write().is_ok());
    }

    #[test]
    fn a_stop_fails_the_next_read() {
        let path = dir("stoppable");
        fs::write(&path, [1; 64]).unwrap();
        let bus = Bus::new(4);
        let mut reader = Stoppable { file: File::open(&path).unwrap(), bus: &bus };
        let mut buf = [0; 16];
        reader.read_exact(&mut buf).unwrap();
        crate::system::stopping(&bus);
        assert!(reader.read_exact(&mut buf).is_err());
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_tag_names_the_bundle_shortly() {
        let bundle = Bundle { id: [0xab; 32], version: 12 };
        assert_eq!(Tag(bundle, Some("vdb")).to_string(), "Bundle abababab version 12 on vdb");
        assert_eq!(Tag(bundle, None).to_string(), "Bundle abababab version 12");
    }
}

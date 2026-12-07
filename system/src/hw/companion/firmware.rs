//! The MCU's firmware, as the system process looks after it: the image carries one,
//! [`record::decide`] says what to do about what the companion reports, and the
//! companion flashes what it is handed, as a descriptor. What is remembered across
//! boots, the flashes each image began and the last good image, is on `/qdos`, in a
//! directory only the system can read (`docs/companion-firmware.md`, "Updates").

use std::{
    fmt,
    fs::File,
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

use companion::{FIRMWARE, FLASH_SIZE, IMAGE_MAX, Report, read_image};
use tracing::{info, warn};

use super::record::{BUDGET, Action, Event, Identity, Image, Left, Now, Record, decide};
use crate::hw::storage;

/// Where the record and the last good image are kept.
pub const DIR: &str = "/qdos/companion";
const RECORD: &str = "record";
/// Far above a record's size, which is bounded: a longer file does not decode.
const RECORD_MAX: u64 = 4 << 10;
const GOOD: &str = "good";
/// There, it turns automatic flashing off, for firmware flashed by hand.
const MANUAL: &str = "manual";

/// The longest wait for the MCU's hello: after the companion starts, which is the
/// hello's period at most, and after a flash, which the T4-S3 answered 1.63 s after
/// its reset. Five times that, for a slower firmware or board; a dead MCU is
/// flashed within seconds all the same.
pub const QUIET: Duration = Duration::from_secs(10);

/// The firmware the image carries.
pub struct Carried {
    file: File,
    identity: Identity,
    flash_size: u32,
}

impl Carried {
    /// Reads it from the image. `None`, logged, if there is none, or it is not one
    /// the MCU can be flashed with.
    pub fn load() -> Option<Self> {
        let file = match File::open(FIRMWARE) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                info!("No companion firmware in this image: the MCU is never flashed");
                return None;
            }
            Err(e) => {
                warn!("{FIRMWARE}: {e}: the MCU is never flashed");
                return None;
            }
        };
        let read = || -> Result<_, String> {
            let size = std::fs::read_to_string(FLASH_SIZE).ok().and_then(|size| size.trim().parse().ok());
            let flash_size = size.ok_or(format!("{FLASH_SIZE} does not say the flash's size"))?;
            let image = read_image(&file).map_err(|e| e.to_string())?;
            esprom::check(flash_size, &[esprom::Region { offset: 0, data: &image }]).map_err(|e| e.to_string())?;
            Ok((esprom::identity(&image).map_err(|e| e.to_string())?, flash_size, image.len()))
        };
        match read() {
            Ok((identity, flash_size, len)) => {
                let mib = flash_size >> 20;
                info!("Companion firmware {} carried ({len} bytes, for a flash of {mib} MiB)", Short(identity));
                Some(Self { file, identity, flash_size })
            }
            Err(e) => {
                warn!("{FIRMWARE}: {e}: the MCU is never flashed");
                None
            }
        }
    }

    #[cfg(test)]
    pub fn new(file: File, identity: Identity, flash_size: u32) -> Self {
        Self { file, identity, flash_size }
    }
}

/// A firmware for the companion to flash.
pub struct Hand {
    pub file: File,
    pub flash_size: u32,
}

/// A report that comes out of turn: a flash's outcome with no flash begun, or a
/// flash begun with none handed over.
#[derive(Debug)]
pub struct OutOfTurn(pub Report);

/// The decisions about the MCU's firmware in this boot, and what they act on.
pub struct Firmware {
    carried: Option<Carried>,
    dir: PathBuf,
    /// Read when the slot commits.
    record: Record,
    good: Option<Identity>,
    committed: bool,
    /// A save failed: nothing is handed over again in this boot, since what it
    /// began might not be counted.
    broken: bool,
    run: Run,
}

/// What a run of the companion has shown.
#[derive(Default)]
struct Run {
    /// What the MCU last said, or that it said nothing within the bound, for the
    /// commit to decide on.
    seen: Option<Event>,
    /// The image handed over, and whether its flash began.
    handed: Option<(Image, bool)>,
    /// The bound on the next hello, and what its passing means.
    wait: Option<(Instant, Event)>,
}

impl Firmware {
    /// Keeps its record and the last good image in `dir`.
    pub fn new(carried: Option<Carried>, dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self { carried, dir, record: Record::default(), good: None, committed: false, broken: false, run: Run::default() }
    }

    /// A run of the companion began at `now`.
    pub fn started(&mut self, now: Instant) {
        self.run = Run { wait: Some((now + QUIET, Event::Quiet)), ..Run::default() };
    }

    /// The run ended: a flash it began was counted when it began.
    pub fn ended(&mut self) {
        self.run = Run::default();
    }

    pub fn committed(&self) -> bool {
        self.committed
    }

    /// When the MCU's silence is next an event.
    pub fn deadline(&self) -> Option<Instant> {
        self.run.wait.map(|(at, _)| at)
    }

    /// At [`Firmware::deadline`] or later: what to hand over about the silence, if anything.
    pub fn expired(&mut self, now: Instant) -> Option<Hand> {
        let (_, event) = self.run.wait.take_if(|(at, _)| *at <= now)?;
        self.run.seen = Some(event);
        self.on(event)
    }

    /// The slot committed: the record is read, and what the MCU said is decided on.
    pub fn commit(&mut self) -> Option<Hand> {
        self.committed = true;
        self.record = match storage::read_private(&self.dir, RECORD, RECORD_MAX) {
            Ok(None) => Record::default(),
            Ok(Some(bytes)) => Record::decode(&bytes).unwrap_or_else(|| {
                warn!("The companion record does not decode, so it counts as empty");
                Record::default()
            }),
            Err(e) => {
                warn!("The companion record cannot be read, so it counts as empty: {e}");
                Record::default()
            }
        };
        self.good = match storage::read_private(&self.dir, GOOD, IMAGE_MAX as u64) {
            Ok(None) => None,
            Ok(Some(image)) => esprom::identity(&image).inspect_err(|e| warn!("The last good companion firmware: {e}")).ok(),
            Err(e) => {
                warn!("The last good companion firmware cannot be read: {e}");
                None
            }
        };
        self.on(self.run.seen?)
    }

    /// What the companion reported at `now`, and what to hand over about it. What
    /// it says of the link can cross a firmware handed over; nothing comes while it
    /// flashes but the flash's outcome.
    pub fn report(&mut self, report: Report, now: Instant) -> Result<Option<Hand>, OutOfTurn> {
        let event = match (report, self.run.handed) {
            (Report::Up | Report::Down | Report::Silent, None | Some((_, false))) => return Ok(None),
            (Report::Hello { identity, .. }, handed @ (None | Some((_, false)))) => {
                self.run.wait = None;
                self.run.seen = Some(Event::Hello(identity));
                if handed.is_some() {
                    return Ok(None);
                }
                Event::Hello(identity)
            }
            (Report::Flashing, Some((image, false))) => {
                self.run.handed = Some((image, true));
                Event::Flashing(image)
            }
            (Report::Flashed, Some((image, true))) => {
                (self.run.handed, self.run.wait) = (None, Some((now + QUIET, Event::Late(image))));
                Event::Flashed(image)
            }
            (Report::FlashFailed(_), Some((image, true))) => {
                (self.run.handed, self.run.wait) = (None, Some((now + QUIET, Event::Quiet)));
                Event::FlashFailed(image)
            }
            _ => return Err(OutOfTurn(report)),
        };
        Ok(self.on(event))
    }

    /// Decides on `event` and acts: the firmware to hand over, if any.
    fn on(&mut self, event: Event) -> Option<Hand> {
        let now = Now {
            carried: self.carried.as_ref().map(|c| c.identity),
            good: self.good,
            committed: self.committed,
            manual: self.dir.join(MANUAL).symlink_metadata().is_ok(),
        };
        let says = Says(event, self);
        match decide(&self.record, &now, event) {
            Action::Nothing | Action::Leave(Left::NoFirmware) => None,
            Action::Flash(image) => self.hand(image, event),
            Action::Count(image) => {
                let id = self.identity(image)?;
                self.record.count(id);
                info!("Flashing {}, try {} of {BUDGET}", self.name(image), self.record.tries(id));
                if let Err(e) = self.save() {
                    self.broken = true;
                    warn!("The companion record cannot be written, so nothing more is flashed in this boot: {e}");
                }
                None
            }
            Action::Good => {
                info!("The MCU runs {}: kept as the last good one", self.name(Image::Carried));
                if let Err(e) = self.keep() {
                    warn!("The carried companion firmware is not kept as the last good one: {e}");
                }
                None
            }
            Action::Up => {
                info!("The MCU runs {} again", self.name(Image::Good));
                self.record.forget(self.good?);
                self.save().inspect_err(|e| warn!("The companion record cannot be written: {e}")).ok()?;
                None
            }
            Action::Leave(Left::Uncommitted) => {
                info!("The MCU {says}: it is flashed only once the slot commits");
                None
            }
            Action::Leave(Left::Manual) => {
                info!("The MCU {says}: left alone, as {}/{MANUAL} asks", self.dir.display());
                None
            }
            Action::Leave(Left::Failed) => {
                let carried = self.name(Image::Carried);
                warn!("The MCU {says}: {carried} used its {BUDGET} flashes without coming up, and nothing else is flashed");
                None
            }
        }
    }

    /// The firmware `image`, to hand over about `event`, once the record is known to
    /// be writable. Logged either way.
    fn hand(&mut self, image: Image, event: Event) -> Option<Hand> {
        let says = Says(event, self).to_string();
        if self.broken || self.run.handed.is_some() {
            info!("The MCU {says}: {} not handed over", self.name(image));
            return None;
        }
        let file = match image {
            Image::Carried => self.carried.as_ref()?.file.try_clone(),
            Image::Good => storage::open_private(&self.dir, GOOD).and_then(|file| file.ok_or(io::ErrorKind::NotFound.into())),
        };
        let flash_size = self.carried.as_ref()?.flash_size;
        let ready = file.and_then(|file| self.save().map(|()| file));
        match ready {
            Ok(file) => {
                info!("The MCU {says}: flashing {}", self.name(image));
                self.run.handed = Some((image, false));
                Some(Hand { file, flash_size })
            }
            Err(e) => {
                self.broken = true;
                warn!("{} is not flashed in this boot: {e}", self.name(image));
                None
            }
        }
    }

    /// Copies the carried firmware as the last good one, unless it is already, and
    /// forgets its flashes.
    fn keep(&mut self) -> io::Result<()> {
        let carried = self.carried.as_ref().ok_or(io::ErrorKind::NotFound)?;
        if self.good != Some(carried.identity) {
            let image = read_image(&carried.file).map_err(io::Error::other)?;
            storage::replace(&self.dir, GOOD, &image)?;
            self.good = Some(carried.identity);
        }
        self.record.forget(carried.identity);
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        storage::replace(&self.dir, RECORD, &self.record.encode())
    }

    fn identity(&self, image: Image) -> Option<Identity> {
        match image {
            Image::Carried => self.carried.as_ref().map(|c| c.identity),
            Image::Good => self.good,
        }
    }

    fn name(&self, image: Image) -> String {
        let id = self.identity(image).map_or("?".into(), |id| Short(id).to_string());
        match image {
            Image::Carried => format!("the carried firmware {id}"),
            Image::Good => format!("the last good firmware {id}"),
        }
    }
}

/// What the MCU said, as an event tells it.
struct Says<'a>(Event, &'a Firmware);

impl fmt::Display for Says<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Event::Hello(id) => write!(f, "runs firmware {}", Short(id)),
            Event::Late(image) => write!(f, "says nothing since {} was flashed", self.1.name(image)),
            _ => f.write_str("says nothing"),
        }
    }
}

/// An identity by its first four bytes, as the companion's hello is logged.
struct Short(Identity);

impl fmt::Display for Short {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().take(4).try_for_each(|b| write!(f, "{b:02x}"))
    }
}

#[cfg(test)]
mod tests;

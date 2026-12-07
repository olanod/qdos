//! The MCU's firmware looked after end to end, on the host: the system's
//! [`Firmware`], the companion library's link and flash as the companion process
//! runs them, and a board made of esprom's fake ROM, whose firmware says hello
//! with the identity of what its flash holds. The clock is fake but for the line
//! sequences' pauses and the ROM's deadlines.

#[path = "../../../../../support/esprom/tests/common/image.rs"]
mod image;
#[path = "../../../../../support/esprom/tests/common/mod.rs"]
mod rom;

use std::{
    fs,
    num::NonZeroU32,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use companion::{Fault, Link, flash};
use esprom::{Lines, Port, Region, Rom};
use link::{Decoder, Frame, Session, WIRE_MAX, encode};

use super::*;
use crate::hw::companion::record::BUDGET;
use rom::FakeRom;

const FLASH: u32 = 16 << 20;
/// Enough of the flash to hold any image the tests make.
const IMAGE_SPAN: usize = 0x20000;
const STEP: Duration = Duration::from_millis(100);
/// GET_SECURITY_INFO's flags with secure boot on.
const SECURE_BOOT: u8 = 1;

/// Three images: what the MCU runs at first, what the system image carries, and
/// the last good one kept on `/qdos`.
fn a() -> (Vec<u8>, Identity) {
    image::image(0xA, 100)
}
fn b() -> (Vec<u8>, Identity) {
    image::image(0xB, 120)
}
fn g() -> (Vec<u8>, Identity) {
    image::image(0x6, 140)
}

/// The T4-S3 as the tests see it: the reset lines into its ROM, the fake ROM, and
/// a firmware that says hello each second while its flash holds an image.
struct Board {
    rom: FakeRom,
    /// In the ROM's download mode, rather than running from flash.
    download: bool,
    /// The download flag the lines set.
    flag: bool,
    /// Every pair the lines were set to, as (DTR, RTS).
    lines: Vec<(bool, bool)>,
    /// The firmware's session, new at each reset into it; none while it is in
    /// download mode or its flash holds no image.
    session: Option<Session>,
    resets: u32,
    /// Its firmware says it is this whatever its flash holds.
    stubborn: Option<Identity>,
    /// The companion is killed as this many FLASH_DATA blocks have gone out.
    kill_at: Option<usize>,
    killed: bool,
    /// The ROM's requests before the test began.
    before: usize,
}

impl Board {
    /// It runs `image`, written into its flash through the fake ROM.
    fn running(image: &[u8]) -> Self {
        let mut board = Self::blank();
        Rom::connect(&mut board.rom).unwrap().flash(FLASH, &[Region { offset: 0, data: image }]).unwrap();
        board.before = board.rom.requests.len();
        board.boot();
        board
    }

    /// Its flash holds no image: it says nothing.
    fn blank() -> Self {
        let rom = FakeRom::new(7);
        let mut board = Self {
            rom,
            download: false,
            flag: false,
            lines: vec![],
            session: None,
            resets: 0,
            stubborn: None,
            kill_at: None,
            killed: false,
            before: 0,
        };
        board.boot();
        board
    }

    fn boot(&mut self) {
        self.resets += 1;
        let image = self.stubborn.or_else(|| esprom::identity(&self.rom.read_flash(0, IMAGE_SPAN)).ok());
        self.session = image.map(|id| Session::new(NonZeroU32::new(0x3c0_0000 + self.resets).unwrap(), id));
    }

    /// What its firmware says it is, if it says anything.
    fn identity(&self) -> Option<Identity> {
        self.session.as_ref().map(|s| s.hello().identity)
    }

    /// FLASH_BEGIN and FLASH_DATA requests since the test began.
    fn writes(&self) -> usize {
        let ops = [rom::FLASH_BEGIN, rom::FLASH_DATA];
        self.rom.requests[self.before..].iter().filter(|r| ops.contains(&r.op)).count()
    }

    fn blocks(&self) -> usize {
        self.rom.requests[self.before..].iter().filter(|r| r.op == rom::FLASH_DATA).count()
    }

    fn check(&self) -> io::Result<()> {
        match self.killed {
            true => Err(io::Error::other("the companion was killed")),
            false => Ok(()),
        }
    }
}

impl Lines for Board {
    /// The USB-Serial-JTAG's reading of the pair (`esprom`'s `lines`).
    fn set(&mut self, dtr: bool, rts: bool) -> io::Result<()> {
        self.check()?;
        self.lines.push((dtr, rts));
        match (dtr, rts) {
            (true, false) => self.flag = true,
            (false, false) => self.flag = false,
            (false, true) => {
                self.download = self.flag;
                self.session = None;
                match self.download {
                    true => self.rom.reset(),
                    false => self.boot(),
                }
            }
            (true, true) => {}
        }
        Ok(())
    }
}

impl Port for Board {
    /// The ROM takes what is written in download mode; the firmware's link is the
    /// rig's.
    fn write_all(&mut self, bytes: &[u8], deadline: std::time::Instant) -> io::Result<()> {
        self.check()?;
        if self.download {
            self.rom.write_all(bytes, deadline)?;
        }
        if self.kill_at.is_some_and(|at| self.blocks() >= at) {
            self.killed = true;
        }
        self.check()
    }

    fn read(&mut self, buf: &mut [u8], deadline: std::time::Instant) -> io::Result<usize> {
        self.check()?;
        match self.download {
            true => self.rom.read(buf, deadline),
            false => Ok(0),
        }
    }
}

/// The board, the companion as its process runs the library, and the system's
/// side, all on one clock.
struct Rig {
    board: Board,
    firmware: Firmware,
    dir: PathBuf,
    carried: Option<(Vec<u8>, Identity)>,
    /// The companion's session while it runs, and how many it ran.
    link: Option<Link>,
    sessions: u32,
    start: Instant,
    at: Duration,
    next_hello: Duration,
    /// Every report the system got.
    reports: Vec<Report>,
    /// Commands sent to the companion.
    commands: usize,
}

impl Rig {
    /// The system process of a boot whose image carries `carried`, keeping its
    /// record in `target/test-companion/<test>`, and `board`. Nothing runs yet.
    fn new(test: &str, carried: Option<(Vec<u8>, Identity)>, board: Board) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-companion").join(test);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut rig = Self {
            board,
            firmware: Firmware::new(None, PathBuf::new()),
            dir: root.join("qdos"),
            carried,
            link: None,
            sessions: 0,
            start: Instant::now(),
            at: Duration::ZERO,
            next_hello: Duration::ZERO,
            reports: vec![],
            commands: 0,
        };
        rig.reboot();
        rig
    }

    /// A new boot of the system, with what `/qdos` holds: the companion starts
    /// again. The board runs on.
    fn reboot(&mut self) {
        let carried = self.carried.as_ref().map(|(image, identity)| {
            let path = self.dir.with_file_name("carried.bin");
            fs::write(&path, image).unwrap();
            Carried::new(File::open(path).unwrap(), *identity, FLASH)
        });
        self.firmware = Firmware::new(carried, &self.dir);
        self.link = None;
    }

    fn commit(&mut self) {
        let now = self.now();
        if let Some(hand) = self.firmware.commit() {
            self.flash(hand, now);
        }
    }

    /// A last good image on `/qdos`, as an earlier boot kept it.
    fn keep(&self, image: &[u8]) {
        storage::replace(&self.dir, GOOD, image).unwrap();
    }

    fn now(&self) -> Instant {
        self.start + self.at
    }

    /// Runs for `time`, a step at a time.
    fn run(&mut self, time: Duration) {
        let end = self.at + time;
        while self.at < end {
            self.step();
            self.at += STEP;
        }
    }

    /// The companion's session: new at each start of the process, and after each
    /// flash.
    fn session(&mut self, now: Instant) {
        self.sessions += 1;
        self.link = Some(Link::new(NonZeroU32::new(0x5bc_0000 + self.sessions).unwrap(), now));
    }

    fn step(&mut self) {
        let now = self.now();
        if self.link.is_none() {
            self.session(now);
            self.firmware.started(now);
        }
        if self.at >= self.next_hello {
            self.next_hello += Duration::from_secs(1);
            if let Some(session) = &self.board.session {
                let hello = encode(Frame::Hello(session.hello()), &mut [0; WIRE_MAX]).unwrap().to_vec();
                let mut reports = vec![];
                self.link.as_mut().unwrap().receive(&hello, now, |r| reports.push(r));
                reports.into_iter().for_each(|r| self.tell(r, now));
            }
        }
        // A flash on the hello ended the process, or began a new session.
        let Some(link) = self.link.as_mut() else { return };
        let (mut out, mut reports) = ([0; WIRE_MAX], vec![]);
        if let Some(bytes) = link.tick(now, &mut out, |r| reports.push(r)) {
            let mut decoder = Decoder::new();
            for &byte in bytes {
                if let (Some(frame), Some(session)) = (decoder.push(byte), &mut self.board.session) {
                    session.receive(frame);
                }
            }
        }
        reports.into_iter().for_each(|r| self.tell(r, now));
        if self.firmware.deadline().is_some_and(|at| at <= now)
            && let Some(hand) = self.firmware.expired(now)
        {
            self.flash(hand, now);
        }
    }

    fn tell(&mut self, report: Report, now: Instant) {
        self.reports.push(report);
        if let Some(hand) = self.firmware.report(report, now).unwrap() {
            self.flash(hand, now);
        }
    }

    /// As the companion process does with a command: it says the flash begins,
    /// reads the image from the descriptor, flashes it, says how that went, and
    /// runs a new session. Killed in the middle, it says nothing more, and the
    /// system starts it again.
    fn flash(&mut self, hand: Hand, now: Instant) {
        self.commands += 1;
        self.tell(Report::Flashing, now);
        let flashed = read_image(&hand.file).and_then(|image| flash(&mut self.board, &image, hand.flash_size));
        if self.board.killed {
            (self.board.killed, self.board.kill_at) = (false, None);
            self.firmware.ended();
            self.link = None;
            return;
        }
        self.session(now);
        self.tell(flashed.map_or_else(Report::FlashFailed, |()| Report::Flashed), now);
    }

    /// The flash reports, in order.
    fn flashes(&self) -> Vec<Report> {
        let flash = |r: &&Report| matches!(r, Report::Flashing | Report::Flashed | Report::FlashFailed(_));
        self.reports.iter().filter(flash).copied().collect()
    }

    fn hellos(&self) -> Vec<Identity> {
        self.reports.iter().filter_map(|r| match r { Report::Hello { identity, .. } => Some(*identity), _ => None }).collect()
    }

    fn record(&self) -> Record {
        storage::decode(&fs::read(self.dir.join(RECORD)).unwrap()).unwrap()
    }

    fn good(&self) -> Option<Identity> {
        fs::read(self.dir.join(GOOD)).ok().map(|image| esprom::identity(&image).unwrap())
    }
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// The images the tests make are images, with the identities said.
#[test]
fn the_test_images_have_their_identities() {
    for (image, identity) in [a(), b(), g()] {
        assert_eq!(esprom::identity(&image), Ok(identity));
    }
    assert_ne!(a().1, b().1);
}

#[test]
fn the_carried_firmware_running_is_left_alone() {
    let (image, identity) = b();
    let mut rig = Rig::new("running", Some(b()), Board::running(&image));
    rig.commit();
    rig.run(secs(30));
    assert_eq!(rig.board.lines, [], "a line was set");
    assert_eq!(rig.board.writes(), 0);
    assert_eq!(rig.commands, 0);
    assert_eq!(rig.hellos(), [identity]);
    assert!(rig.reports.contains(&Report::Up));
    // Kept as the last good one, as it is up.
    assert_eq!(rig.good(), Some(identity));
}

#[test]
fn another_firmware_is_flashed_and_comes_up() {
    let (image, identity) = b();
    let mut rig = Rig::new("another", Some(b()), Board::running(&a().0));
    rig.commit();
    rig.run(secs(30));
    assert_eq!(rig.commands, 1);
    assert_eq!(rig.flashes(), [Report::Flashing, Report::Flashed]);
    assert_eq!(rig.hellos(), [a().1, identity]);
    assert_eq!(rig.reports.last(), Some(&Report::Up));
    assert_eq!(rig.board.identity(), Some(identity));
    assert_eq!(rig.board.rom.read_flash(0, image.len()), image);
    assert_eq!(rig.good(), Some(identity));
    assert_eq!(rig.record().tries(identity), 0, "its flash is forgotten once it is up");
    // The next boot finds it running.
    rig.reboot();
    rig.commit();
    rig.run(secs(30));
    assert_eq!(rig.commands, 1);
}

#[test]
fn a_silent_mcu_is_flashed_after_the_bound() {
    let (_, identity) = b();
    let mut rig = Rig::new("silent", Some(b()), Board::blank());
    rig.commit();
    rig.run(QUIET - STEP);
    assert_eq!(rig.commands, 0, "flashed before the bound");
    rig.run(secs(20));
    assert_eq!(rig.commands, 1);
    assert_eq!(rig.hellos(), [identity]);
    assert_eq!(rig.reports.last(), Some(&Report::Up));
}

/// The ROM says the chip has secure boot on: nothing is written, the chip is
/// reset into what it ran, and it is tried again within the budget, and never
/// after, in this boot or the next.
#[test]
fn a_chip_the_rom_refuses_is_never_written() {
    let mut board = Board::running(&a().0);
    board.rom.security_info[0] = SECURE_BOOT;
    let mut rig = Rig::new("refused", Some(b()), board);
    rig.commit();
    rig.run(secs(60));
    let failed = [Report::Flashing, Report::FlashFailed(Fault::Chip)];
    assert_eq!(rig.flashes(), failed.repeat(BUDGET.into()));
    assert_eq!(rig.board.writes(), 0);
    assert_eq!(rig.board.identity(), Some(a().1), "not reset into its firmware");
    assert_eq!(rig.record().tries(b().1), BUDGET);
    rig.reboot();
    rig.commit();
    rig.run(secs(60));
    assert_eq!(rig.commands, usize::from(BUDGET));
}

/// The MCU says it runs the old firmware however it is flashed: the carried one is
/// flashed until its budget ends, then the last good one until its own does, and
/// then nothing, in this boot or the next.
#[test]
fn a_firmware_that_never_comes_up_is_flashed_until_its_budget_ends() {
    let mut board = Board::running(&a().0);
    board.stubborn = Some(a().1);
    let mut rig = Rig::new("never", Some(b()), board);
    rig.keep(&g().0);
    rig.commit();
    rig.run(secs(120));
    let budget = usize::from(BUDGET);
    assert_eq!(rig.commands, 2 * budget);
    assert_eq!(rig.flashes(), [Report::Flashing, Report::Flashed].repeat(2 * budget));
    // Each was written: the carried one first, then the last good one.
    assert_eq!(rig.board.rom.read_flash(0, g().0.len()), g().0);
    assert_eq!((rig.record().tries(b().1), rig.record().tries(g().1)), (BUDGET, BUDGET));
    rig.reboot();
    rig.commit();
    rig.run(secs(60));
    assert_eq!(rig.commands, 2 * budget);
}

/// The carried firmware fails, and the last good one comes back up.
#[test]
fn the_last_good_firmware_is_flashed_when_the_carried_one_fails() {
    let board = Board::running(&a().0);
    // A carried image that does not boot: its app's hash is broken in flash.
    let (mut broken, identity) = b();
    *broken.last_mut().unwrap() ^= 1;
    let mut rig = Rig::new("fallback", Some((broken, identity)), board);
    rig.keep(&g().0);
    rig.commit();
    rig.run(secs(120));
    assert_eq!(rig.commands, usize::from(BUDGET) + 1);
    assert_eq!(rig.hellos().last(), Some(&g().1));
    assert_eq!(rig.reports.last(), Some(&Report::Up));
    assert_eq!((rig.record().tries(identity), rig.record().tries(g().1)), (BUDGET, 0));
    assert_eq!(rig.good(), Some(g().1));
}

#[test]
fn without_a_carried_firmware_nothing_is_flashed() {
    for (name, board) in [("none-running", Board::running(&a().0)), ("none-blank", Board::blank())] {
        let mut rig = Rig::new(name, None, board);
        rig.commit();
        rig.run(secs(60));
        assert_eq!((rig.commands, rig.board.lines.len()), (0, 0), "{name}");
    }
}

/// The companion is killed in the middle of the write: the flash it began is
/// counted, on `/qdos`. It is started again, the MCU says nothing, as its flash is
/// cut, and it is flashed again, its budget one less.
#[test]
fn a_companion_killed_mid_write_flashes_again_within_the_budget() {
    let mut board = Board::running(&a().0);
    board.kill_at = Some(10);
    let (image, identity) = b();
    let mut rig = Rig::new("killed", Some(b()), board);
    rig.commit();
    rig.run(STEP);
    assert_eq!((rig.commands, rig.flashes()), (1, vec![Report::Flashing]));
    assert_eq!(rig.record().tries(identity), 1);
    assert_eq!(rig.board.identity(), None, "the cut flash runs");
    rig.run(secs(30));
    assert_eq!(rig.commands, 2);
    assert_eq!(rig.flashes(), [Report::Flashing, Report::Flashing, Report::Flashed]);
    assert_eq!(rig.board.rom.read_flash(0, image.len()), image);
    assert_eq!(rig.reports.last(), Some(&Report::Up));
    assert_eq!(rig.record().tries(identity), 0);
}

#[test]
fn nothing_is_flashed_before_the_commit() {
    let mut rig = Rig::new("uncommitted", Some(b()), Board::running(&a().0));
    rig.run(secs(60));
    assert_eq!((rig.commands, rig.board.lines.len()), (0, 0));
    assert!(!rig.dir.exists(), "/qdos was written before the commit");
    rig.commit();
    rig.run(secs(30));
    assert_eq!(rig.commands, 1);
    assert_eq!(rig.board.identity(), Some(b().1));
}

/// A trial boot commits after 30 s, long past the bound on the MCU's hello: an MCU
/// silent until then is flashed at the commit, not at the next boot.
#[test]
fn a_silent_mcu_is_flashed_at_the_commit() {
    let mut rig = Rig::new("uncommitted-silent", Some(b()), Board::blank());
    rig.run(secs(30));
    assert_eq!(rig.commands, 0);
    rig.commit();
    assert_eq!(rig.commands, 1, "not flashed at the commit");
    rig.run(secs(10));
    assert_eq!(rig.board.identity(), Some(b().1));
}

#[test]
fn manual_flashing_is_left_alone() {
    for (name, board) in [("manual-running", Board::running(&a().0)), ("manual-blank", Board::blank())] {
        let mut rig = Rig::new(name, Some(b()), board);
        fs::create_dir_all(&rig.dir).unwrap();
        fs::write(rig.dir.join(MANUAL), "").unwrap();
        rig.commit();
        rig.run(secs(60));
        assert_eq!((rig.commands, rig.board.lines.len()), (0, 0), "{name}");
    }
}

/// The record and the last good image are each replaced whole, in a directory
/// only the system can read; a record that does not decode counts as empty.
#[test]
fn the_record_and_the_last_good_image_are_private_and_replaced_whole() {
    let mut rig = Rig::new("files", Some(b()), Board::running(&a().0));
    // A record from before, which its replacement does not write over: the name
    // comes to another file, and a link to the old one keeps its bytes.
    let (record, old) = (rig.dir.join(RECORD), rig.dir.join("old"));
    fs::create_dir_all(&rig.dir).unwrap();
    fs::write(&record, b"\x01before").unwrap();
    fs::hard_link(&record, &old).unwrap();
    rig.commit();
    rig.run(secs(30));
    assert_eq!(rig.commands, 1);
    let inode = |path: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(path).unwrap());
    assert_ne!(inode(&record), inode(&old));
    assert_eq!(fs::read(&old).unwrap(), b"\x01before");
    fs::remove_file(old).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&rig.dir), 0o700);
    assert_eq!((mode(&rig.dir.join(RECORD)), mode(&rig.dir.join(GOOD))), (0o600, 0o600));
    let names: Vec<_> = fs::read_dir(&rig.dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(fs::read(rig.dir.join(GOOD)).unwrap(), b().0);

    // A record that does not decode counts as empty: the carried firmware runs
    // and is kept, so nothing is flashed.
    fs::write(rig.dir.join(RECORD), b"\x01garbage").unwrap();
    rig.reboot();
    rig.commit();
    rig.run(secs(10));
    assert_eq!(rig.commands, 1);
}

/// What the companion reports out of turn is refused.
#[test]
fn a_flash_report_out_of_turn_is_refused() {
    let mut firmware = Firmware::new(None, PathBuf::new());
    let now = Instant::now();
    firmware.started(now);
    for report in [Report::Flashing, Report::Flashed, Report::FlashFailed(Fault::Tty)] {
        assert!(firmware.report(report, now).is_err(), "{report:?}");
    }
    assert!(matches!(firmware.report(Report::Up, now), Ok(None)));
}

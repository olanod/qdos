//! A development tool for the companion's ROM, step by step:
//!
//! ```text
//! esprom <tty> enter                                 reset into download mode
//! esprom <tty> run                                   reset into the firmware
//! esprom <tty> info                                  sync and GET_SECURITY_INFO, in download mode
//! esprom <tty> flash <flash-size> <offset>=<file>... enter, connect, write, verify, run
//! esprom <tty> watch                                 the SBC's side of the link, until stopped
//! esprom identity <image>                            the identity the image's firmware sends
//! ```
//!
//! Sizes and offsets are decimal, `0x` hex, or with an `M` for MiB: `flash 16M 0x10000=app.bin`.
//!
//! `info` after a separate `enter` can lose to an RTC watchdog the firmware armed, which
//! keeps counting in download mode; `flash` connects right after the reset, and does not
//! wait to show the ROM's banner, which the sync skips.
//!
//! `watch` sends a hello now and every second, with an identity of zeros, and says
//! what the companion's hellos say: its session id, which is new at each of its
//! starts, its identity, and whether it holds ours (`up`).

#![forbid(unsafe_code)]
#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use esprom::{Port, Region, Rom, check, enter_download, identity, run_firmware, tty::Tty};
use link::{Decoder, Event, Session, WIRE_MAX};
use std::{
    env, fs,
    hash::{BuildHasher, RandomState},
    io,
    num::NonZeroU32,
    process::ExitCode,
    time::{Duration, Instant},
};

const USAGE: &str =
    "usage: esprom <tty> enter | run | info | watch | flash <flash-size> <offset>=<file>...; esprom identity <image>";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

enum Step {
    Enter,
    Run,
    Info,
    Watch,
    Flash { size: u32, files: Vec<(u32, Vec<u8>)> },
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let log = Log(Instant::now());
    match run(&log, &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log.say(format_args!("failed: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn run(log: &Log, args: &[String]) -> Result<()> {
    if let [step, image] = args
        && step == "identity"
    {
        let image = fs::read(image).map_err(|e| format!("{image}: {e}"))?;
        println!("{}", Hex(&identity(&image)?));
        return Ok(());
    }
    let [path, step, rest @ ..] = args else { return Err(USAGE.into()) };
    // The files, numbers and regions first: nothing touches the chip on a typo.
    let step = match (step.as_str(), rest) {
        ("enter", []) => Step::Enter,
        ("run", []) => Step::Run,
        ("info", []) => Step::Info,
        ("watch", []) => Step::Watch,
        ("flash", [size, files @ ..]) if !files.is_empty() => {
            let (size, files) = (number(size)?, load(files)?);
            check(size, &regions(&files))?;
            Step::Flash { size, files }
        }
        _ => return Err(USAGE.into()),
    };
    let mut tty = Tty::open(path)?;
    log.say(format_args!("opened {path}"));
    match step {
        Step::Enter => reset(log, &mut tty, "into download mode", enter_download),
        Step::Run => reset(log, &mut tty, "into the firmware", run_firmware),
        Step::Info => connect(log, &mut tty).map(drop),
        Step::Watch => watch(log, &mut tty),
        Step::Flash { size, files } => {
            let regions = regions(&files);
            log.say(format_args!("resetting into download mode, and connecting at once"));
            enter_download(&mut tty)?;
            if let Err(e) = flash(log, &mut tty, size, &regions) {
                log.say(format_args!("the chip is left in download mode; `esprom {path} run` starts its firmware"));
                return Err(e);
            }
            reset(log, &mut tty, "into the firmware", run_firmware)
        }
    }
}

fn connect<'t>(log: &Log, tty: &'t mut Tty) -> Result<Rom<&'t mut Tty>> {
    let rom = Rom::connect(tty)?;
    let info = rom.security_info();
    log.say(format_args!(
        "synced, RTC watchdog off: chip id {}, flags {:#x}, flash encryption count {}, key purposes {:02x?}, api {}",
        info.chip_id, info.flags, info.flash_crypt_cnt, info.key_purposes, info.api_version
    ));
    Ok(rom)
}

fn flash(log: &Log, tty: &mut Tty, size: u32, regions: &[Region]) -> Result<()> {
    let mut rom = connect(log, tty)?;
    for r in regions {
        log.say(format_args!("writing {} bytes at {:#x} into a flash of {size:#x}", r.data.len(), r.offset));
    }
    rom.flash(size, regions)?;
    log.say(format_args!("written, and the ROM's MD5 of each region is ours"));
    Ok(())
}

/// Runs a line sequence, then shows what the chip prints.
fn reset(log: &Log, tty: &mut Tty, what: &str, sequence: fn(&mut Tty) -> io::Result<()>) -> Result<()> {
    log.say(format_args!("resetting {what}"));
    sequence(tty)?;
    let text = drain(tty, Duration::from_millis(1500))?;
    if text.is_empty() {
        log.say(format_args!("the chip printed nothing"));
    }
    for line in text.split_inclusive(|&b| b == b'\n') {
        log.say(format_args!("chip: {}", line.escape_ascii()));
    }
    Ok(())
}

/// Runs a session with the companion's firmware, by the link's rules, and says what
/// changes: until the tty hangs up or the tool is stopped.
fn watch(log: &Log, tty: &mut Tty) -> Result<()> {
    const PERIOD: Duration = Duration::from_secs(1);
    let id = loop {
        if let Some(id) = NonZeroU32::new(RandomState::new().hash_one(()) as u32) {
            break id;
        }
    };
    log.say(format_args!("session {id:#010x}"));
    let (mut session, mut decoder) = (Session::new(id, [0; 32]), Decoder::new());
    let mut next = Instant::now();
    loop {
        if Instant::now() >= next {
            let hello = link::encode(link::Frame::Hello(session.hello()), &mut [0; WIRE_MAX])?.to_vec();
            if let Err(e) = tty.write_all(&hello, next + PERIOD / 10) {
                log.say(format_args!("a hello was not written: {e}"));
            }
            next += PERIOD;
        }
        let mut buf = [0; 256];
        let n = tty.read(&mut buf, next)?;
        for &b in buf.get(..n).unwrap_or_default() {
            let Some(frame) = decoder.push(b) else { continue };
            match session.receive(frame) {
                Some(Event::Peer { hello, up }) => log.say(format_args!(
                    "companion: session {:#010x}, version {}, identity {}, {}",
                    hello.session,
                    hello.version,
                    Hex(&hello.identity),
                    if up { "up" } else { "not up" }
                )),
                Some(Event::Up) => log.say(format_args!("up")),
                Some(Event::Down) => log.say(format_args!("down")),
                Some(Event::Message(body)) => log.say(format_args!("a message of {} bytes", body.len())),
                None => {}
            }
        }
    }
}

/// Bytes as hex digits.
struct Hex<'a>(&'a [u8]);

impl std::fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// What the chip prints until it has been quiet for half a second, for `at_most`.
fn drain(port: &mut impl Port, at_most: Duration) -> io::Result<Vec<u8>> {
    let end = Instant::now() + at_most;
    let (mut out, mut buf) = (vec![], [0; 256]);
    loop {
        let n = port.read(&mut buf, end.min(Instant::now() + Duration::from_millis(500)))?;
        match buf.get(..n) {
            Some(got) if n > 0 => out.extend_from_slice(got),
            _ => return Ok(out),
        }
    }
}

fn regions(files: &[(u32, Vec<u8>)]) -> Vec<Region<'_>> {
    files.iter().map(|(offset, data)| Region { offset: *offset, data }).collect()
}

/// `<offset>=<file>` each, read.
fn load(args: &[String]) -> Result<Vec<(u32, Vec<u8>)>> {
    args.iter()
        .map(|arg| {
            let (offset, file) = arg.split_once('=').ok_or(USAGE)?;
            Ok((number(offset)?, fs::read(file).map_err(|e| format!("{file}: {e}"))?))
        })
        .collect()
}

fn number(s: &str) -> Result<u32> {
    let n = if let Some(mib) = s.strip_suffix('M') {
        mib.parse::<u32>().ok().and_then(|n| n.checked_mul(1 << 20))
    } else if let Some(hex) = s.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).ok()
    } else {
        s.parse().ok()
    };
    Ok(n.ok_or_else(|| format!("not a number: {s}"))?)
}

/// Lines on stdout, with the time since the start.
struct Log(Instant);

impl Log {
    fn say(&self, msg: std::fmt::Arguments) {
        println!("+{:8.3} {msg}", self.0.elapsed().as_secs_f64());
    }
}

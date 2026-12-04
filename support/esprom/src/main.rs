//! A development tool for the companion's ROM, step by step:
//!
//! ```text
//! esprom <tty> enter                                 reset into download mode
//! esprom <tty> run                                   reset into the firmware
//! esprom <tty> info                                  sync and GET_SECURITY_INFO, in download mode
//! esprom <tty> flash <flash-size> <offset>=<file>... enter, connect, write, verify, run
//! ```
//!
//! Sizes and offsets are decimal, `0x` hex, or with an `M` for MiB: `flash 16M 0x10000=app.bin`.
//!
//! `info` after a separate `enter` can lose to an RTC watchdog the firmware armed, which
//! keeps counting in download mode; `flash` connects right after the reset, and does not
//! wait to show the ROM's banner, which the sync skips.

#![deny(unsafe_code)]
#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use esprom::{Port, Region, Rom, check, enter_download, run_firmware, tty::Tty};
use std::{
    env, fs, io,
    process::ExitCode,
    time::{Duration, Instant},
};

const USAGE: &str = "usage: esprom <tty> enter | run | info | flash <flash-size> <offset>=<file>...";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

enum Step {
    Enter,
    Run,
    Info,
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
    let [path, step, rest @ ..] = args else { return Err(USAGE.into()) };
    // The files, numbers and regions first: nothing touches the chip on a typo.
    let step = match (step.as_str(), rest) {
        ("enter", []) => Step::Enter,
        ("run", []) => Step::Run,
        ("info", []) => Step::Info,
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

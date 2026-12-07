//! Drives a development board from the bench: its serial console, the CRC-32 of an
//! image written to it, a USB stick for it.

#![deny(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use bench::console::{self, Port, Steps};
use clap::Parser;
use std::{
    error::Error,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Parser)]
#[command(about = "Drives a development board from the bench")]
enum Command {
    /// The board's serial console for one step: reopened whenever it goes away, each
    /// line stamped with the seconds since the start, the raw bytes appended to a log.
    Console {
        /// The adapter: a tty's path, or the USB VID:PID of one to find (a CH343).
        #[arg(long, default_value = "1a86:55d3")]
        port: Port,
        /// The log the raw bytes are appended to.
        #[arg(long, default_value = "target/bench/console.log")]
        log: PathBuf,
        #[command(flatten)]
        steps: Steps,
    },
    /// The CRC-32 of a file, as U-Boot's `crc32` command prints it.
    Crc32 { file: PathBuf },
    /// Writes a file to the start of a removable disk through UDisks2, without root,
    /// and reads it back.
    Stick {
        file: PathBuf,
        /// The disk's name, such as sdb.
        #[arg(long)]
        device: String,
        /// The disk's size in bytes: any other disk is refused.
        #[arg(long)]
        size: u64,
    },
}

fn main() -> ExitCode {
    match run(Command::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bench: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::Console { port, log, steps } => {
            if let Some(dir) = log.parent() {
                fs::create_dir_all(dir)?;
            }
            let mut log = File::options().append(true).create(true).open(log)?;
            io::Write::write_all(&mut log, format!("\n=== bench console, Unix time {} ===\n", unix_now()).as_bytes())?;
            console::run(&steps, || port.find(Path::new("/sys")), &mut io::stdout().lock(), &mut log)
        }
        Command::Crc32 { file } => {
            println!("{:08x}", bench::crc32(File::open(file)?)?);
            Ok(())
        }
        Command::Stick { file, device, size } => bench::stick::write(&file, &device, size),
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

//! The chip's reset lines and the two sequences over them.
//!
//! The ESP32-S3's USB-Serial-JTAG device reads the host's DTR and RTS as a pair
//! (the ESP32-S3's Technical Reference Manual, Table 33.3-2), written here as (DTR, RTS):
//! (1,0) sets the download flag, (0,1) resets the chip, (0,0) clears the flag and
//! (1,1) does nothing. Linux sends both lines in one request whenever either changes,
//! so changing them one at a time passes through a pair of its own: from the (1,1) of
//! a freshly opened port, clearing DTR alone is a reset. Hence one call for both.

use std::{io, thread, time::Duration};

/// The two lines into the chip's reset logic: a tty's modem lines, or GPIOs of the SBC
/// wired the same way, or a simulator's.
pub trait Lines {
    /// Sets DTR and RTS together, in one step the chip sees as one.
    fn set(&mut self, dtr: bool, rts: bool) -> io::Result<()>;
}

const PAUSE: Duration = Duration::from_millis(100);

/// Each step is (DTR, RTS) and how long to hold it.
type Step = (bool, bool, Duration);

/// The reset pair's hold into download mode: the ROM answered a SYNC sent 10 ms after
/// it, and esptool's 100 ms let a firmware's 100 ms RTC watchdog win every time.
const RESET_HOLD: Duration = Duration::from_millis(10);

/// esptool's `usb_jtag_bootloader_reset` as pairs: set the flag, then reset through
/// (1,1) rather than (0,0), which would clear it.
const DOWNLOAD: [Step; 5] = [
    (false, false, PAUSE),
    (true, false, PAUSE),
    (true, true, Duration::ZERO),
    (false, true, RESET_HOLD),
    (false, false, Duration::ZERO),
];

/// A reset with the flag clear first, so the chip boots from flash.
const FIRMWARE: [Step; 3] =
    [(false, false, PAUSE), (false, true, PAUSE.saturating_mul(2)), (false, false, Duration::ZERO)];

/// Resets the chip into the ROM's download mode, which then prints its banner and
/// waits for a SYNC. Works whatever the firmware is doing, as long as it leaves the USB
/// port alone. Returns 10 ms after the reset; connect at once, since an RTC watchdog
/// the firmware armed keeps counting in download mode.
pub fn enter_download(lines: &mut impl Lines) -> io::Result<()> {
    run(lines, &DOWNLOAD)
}

/// Resets the chip into the firmware in its flash. Takes 300 ms.
pub fn run_firmware(lines: &mut impl Lines) -> io::Result<()> {
    run(lines, &FIRMWARE)
}

fn run(lines: &mut impl Lines, steps: &[Step]) -> io::Result<()> {
    for &(dtr, rts, hold) in steps {
        lines.set(dtr, rts)?;
        thread::sleep(hold);
    }
    Ok(())
}
